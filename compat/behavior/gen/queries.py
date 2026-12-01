#!/usr/bin/env python3
"""Seeded random SELECT queries over the shop fixture, for the behavior suite.

    python3 compat/behavior/gen/queries.py --seed N --count M \
        > compat/behavior/tests/generated_queries/seed_N.sql

Every query is built by typed recursive expansion over a description of the
schema in compat/behavior/fixtures/shop.sql, then given a result that cannot
vary from run to run (a total ORDER BY, one row, `--@ unordered`, or a
count-and-hash wrapper), then emitted with a few cheap variants (EXPLAIN, a
planner switch, binary results, a bound parameter).  See
compat/behavior/gen/README.md.

Determinism: the only source of randomness is one random.Random(seed); the
generator never iterates a set, never hashes a string, never looks at the
clock, and formats no Python float.  The same seed prints the same file.
Plain Python 3.9 standard library.
"""

import argparse
import random
import sys

# ---------------------------------------------------------------------------
# Types.  The names are the generator's own; SQLNAME gives the SQL spelling.

INT4 = 'int4'
INT8 = 'int8'
NUM = 'numeric'
FLOAT4 = 'float4'
FLOAT8 = 'float8'
TEXT = 'text'
BPCHAR = 'bpchar'
BOOL = 'bool'
TSTZ = 'timestamptz'
INTERVAL = 'interval'
DATE = 'date'
JSONB = 'jsonb'
TEXTARR = 'text[]'
INTARR = 'int4[]'
STATUS = 'order_status'

SQLNAME = {
    INT4: 'int', INT8: 'bigint', NUM: 'numeric', FLOAT4: 'real',
    FLOAT8: 'float8', TEXT: 'text', BPCHAR: 'char(2)', BOOL: 'boolean',
    TSTZ: 'timestamptz', INTERVAL: 'interval', DATE: 'date', JSONB: 'jsonb',
    TEXTARR: 'text[]', INTARR: 'int[]', STATUS: 'order_status',
}

# Where a value of the key type is wanted, values of these types may be used
# as they are: PostgreSQL casts them implicitly, and wherever two branches
# meet (CASE, COALESCE, UNION, VALUES) it finds the common type.
COMPAT = {
    INT4: [INT4], INT8: [INT8, INT4], NUM: [NUM, INT4, INT8],
    FLOAT4: [FLOAT4], FLOAT8: [FLOAT8, FLOAT4, NUM, INT4, INT8],
    TEXT: [TEXT, BPCHAR], BPCHAR: [BPCHAR], BOOL: [BOOL],
    TSTZ: [TSTZ, DATE], INTERVAL: [INTERVAL], DATE: [DATE], JSONB: [JSONB],
    TEXTARR: [TEXTARR], INTARR: [INTARR], STATUS: [STATUS],
}

ALL_TYPES = [INT4, INT8, NUM, FLOAT4, FLOAT8, TEXT, BPCHAR, BOOL, TSTZ,
             INTERVAL, DATE, JSONB, TEXTARR, INTARR, STATUS]
# Types with min() and max().
MINMAX_TYPES = [INT4, INT8, NUM, FLOAT4, FLOAT8, TEXT, BPCHAR, TSTZ, INTERVAL,
                DATE, TEXTARR, INTARR, STATUS]

# The types a select-list column is asked for, with weights.
OUT_TYPES = [(7, INT4), (4, INT8), (5, NUM), (2, FLOAT8), (7, TEXT), (3, BOOL),
             (3, TSTZ), (2, INTERVAL), (1, DATE), (2, JSONB), (1, TEXTARR),
             (1, INTARR), (2, STATUS)]
# The types a comparison is made in.
CMP_TYPES = [(6, INT4), (2, INT8), (4, NUM), (1, FLOAT8), (5, TEXT), (4, TSTZ),
             (1, INTERVAL), (1, DATE), (2, STATUS), (1, BOOL), (1, JSONB),
             (1, TEXTARR)]

# ---------------------------------------------------------------------------
# The schema of fixtures/shop.sql, with constants that occur in the data.


class Col(object):
    """A column of a FROM item.  nd is the number of distinct values, domain
    says which columns hold the same kind of key (and so join), samples are
    values that occur (and a few that do not), kind names special content."""

    def __init__(self, name, typ, nullable=False, nd=1000, domain=None,
                 samples=None, indexed=False, kind=None):
        self.name = name
        self.type = typ
        self.nullable = nullable
        self.nd = nd
        self.domain = domain
        self.samples = samples or []
        self.indexed = indexed
        self.kind = kind

    def renamed(self, name, nd=None):
        c = Col(name, self.type, self.nullable, self.nd if nd is None else nd,
                self.domain, self.samples, self.indexed, self.kind)
        return c


STATUSES = ['new', 'paid', 'shipped', 'delivered', 'cancelled']
COUNTRIES = ['US', 'DE', 'FR', 'JP', 'BR', 'IN', 'GB', 'CA']
CATEGORY_NAMES = ['Everything', 'Electronics', 'Home', 'Outdoors', 'Phones',
                  'Laptops', 'Audio', 'Kitchen', 'Furniture', 'Camping',
                  'Cycling', 'Headphones']
TS_2024 = ['2024-01-01 07:13:00+00', '2024-01-20 00:00:00+00',
           '2024-02-15 12:00:00+00', '2024-03-01 00:00:00+00',
           '2024-04-10 06:30:00+00', '2024-05-31 00:00:00+00']
TS_2025 = ['2025-01-01 00:00:00+00', '2025-01-15 08:00:00+00',
           '2025-02-01 00:00:00+00', '2025-03-01 00:00:00+00',
           '2025-04-15 12:30:00+00', '2025-06-01 00:00:00+00',
           '2025-07-04 02:11:00+00', '2025-09-30 23:59:59+00',
           '2025-11-11 11:11:00+00', '2025-12-31 00:00:00+00']


def table_defs():
    t = {}
    t['customers'] = (500, 'cu', [
        Col('id', INT4, nd=500, domain='customer', indexed=True,
            samples=[1, 2, 3, 7, 42, 99, 250, 377, 499, 500, 501]),
        Col('email', TEXT, nd=500, domain='email', indexed=True, kind='email',
            samples=['user1@example.com', 'user42@example.com',
                     'user250@example.com', 'user500@example.com',
                     'nobody@example.com']),
        Col('name', TEXT, nd=500, kind='cname',
            samples=['Customer 1', 'Customer 42', 'Customer 250', 'Customer 9']),
        Col('country', BPCHAR, nd=8, domain='country', kind='country',
            samples=COUNTRIES + ['XX']),
        Col('signed_up', TSTZ, nd=500, kind='ts2024', samples=TS_2024),
        Col('credit', NUM, nd=490, kind='money',
            samples=['0', '10.00', '100', '123.45', '250.00', '499.99']),
        Col('tags', TEXTARR, nd=3, kind='tags'),
        Col('profile', JSONB, nullable=True, nd=300, kind='profile'),
    ])
    t['categories'] = (12, 'ca', [
        Col('id', INT4, nd=12, domain='category', indexed=True,
            samples=list(range(1, 13)) + [99]),
        Col('parent_id', INT4, nullable=True, nd=4, domain='category',
            samples=[1, 2, 3, 4, 7]),
        Col('name', TEXT, nd=12, kind='catname', samples=CATEGORY_NAMES + ['Garden']),
    ])
    t['products'] = (200, 'pr', [
        Col('id', INT4, nd=200, domain='product', indexed=True,
            samples=[1, 2, 5, 23, 46, 99, 100, 150, 199, 200, 201]),
        Col('sku', TEXT, nd=200, indexed=True, kind='sku',
            samples=['SKU-00001', 'SKU-00042', 'SKU-00200', 'SKU-99999']),
        Col('name', TEXT, nd=200, kind='pname',
            samples=['Product 1', 'Product 77', 'Product 200']),
        Col('category_id', INT4, nd=8, domain='category',
            samples=[5, 6, 7, 8, 9, 10, 11, 12, 1]),
        Col('price', NUM, nd=200, domain='money', kind='money',
            samples=['5.01', '42.50', '100.00', '300', '500.00', '999.99']),
        Col('weight_kg', FLOAT4, nullable=True, nd=182, kind='weight',
            samples=['0', '1.3', '10.5', '20', '39.9']),
        Col('attrs', JSONB, nd=200, kind='attrs'),
        Col('discontinued', BOOL, nd=2),
    ])
    t['inventory'] = (200, 'iv', [
        Col('product_id', INT4, nd=200, domain='product', indexed=True,
            samples=[1, 5, 46, 100, 200]),
        Col('on_hand', INT4, nd=120, samples=[0, 1, 10, 53, 100, 119]),
        Col('reorder_at', INT4, nd=20, samples=[10, 15, 20, 29]),
    ])
    t['orders'] = (4000, 'od', [
        Col('id', INT8, nd=4000, domain='order', indexed=True,
            samples=[1, 2, 7, 40, 97, 100, 1000, 2500, 3999, 4000, 4001]),
        Col('customer_id', INT4, nd=500, domain='customer', indexed=True,
            samples=[1, 2, 42, 250, 500]),
        Col('status', STATUS, nd=5, domain='status', samples=STATUSES),
        Col('placed_at', TSTZ, nd=4000, indexed=True, kind='ts2025', samples=TS_2025),
        Col('shipped_at', TSTZ, nullable=True, nd=2300, kind='ts2025', samples=TS_2025),
        Col('note', TEXT, nullable=True, nd=42, kind='note', samples=['gift wrap']),
    ])
    t['order_items'] = (10000, 'oi', [
        Col('order_id', INT8, nd=4000, domain='order', indexed=True,
            samples=[1, 2, 7, 40, 100, 1000, 3999, 4000]),
        Col('line_no', INT4, nd=4, samples=[1, 2, 3, 4, 5]),
        Col('product_id', INT4, nd=200, domain='product', indexed=True,
            samples=[1, 5, 46, 100, 200]),
        Col('quantity', INT4, nd=5, samples=[1, 2, 3, 4, 5, 0]),
        Col('unit_price', NUM, nd=200, domain='money', kind='money',
            samples=['5.01', '42.50', '100.00', '500.00']),
    ])
    return t


TABLES = table_defs()
TABLE_NAMES = ['customers', 'categories', 'products', 'inventory', 'orders', 'order_items']
# How likely each table is as a FROM item.
TABLE_WEIGHTS = [(5, 'customers'), (3, 'categories'), (5, 'products'),
                 (2, 'inventory'), (6, 'orders'), (4, 'order_items')]

JSON_KEYS = {'profile': ['newsletter', 'age', 'langs'],
             'attrs': ['color', 'rating']}
TEXT_PATTERNS = {
    'email': ['user1%', '%0@example.com', 'user_@%', '%@example.com', 'USER%', 'user4%'],
    'cname': ['Customer 1%', 'Customer _', '%5', '%er 4%', 'customer%'],
    'catname': ['%o%', 'C%', '%ing', 'H%', '_a%'],
    'sku': ['SKU-000%', 'SKU-001__', '%7', 'sku-%', 'SKU-0019_'],
    'pname': ['Product 1%', 'Product __', '%0', 'product%'],
    'note': ['gift%', '%note%', 'long note %', '%wrap'],
    'country': ['U%', '_E', '%R', 'j%'],
}
REGEXES = {
    'email': ['^user[0-9]+@', '^user1[0-9]@', '9@', '^USER', 'e\\.com$'],
    'cname': ['^Customer [1-3]', '0$', ' [0-9]{3}$', 'customer'],
    'catname': ['^[A-H]', 'o.e', 'ing$', '(Home|Audio)'],
    'sku': ['^SKU-0+1', '[05]$', '-001', 'sku'],
    'pname': ['^Product [1-5]$', '1.?0', '9$'],
    'note': ['^gift', 'note', '^long( note)+'],
    'country': ['^[A-F]', 'S$', '[JN]'],
}

# Columns that hold the same key.  Joins are made between these.
INDEXED_DOMAINS = ['customer', 'order', 'product', 'category']

# ---------------------------------------------------------------------------
# Budgets: what keeps every statement fast on an assertion-enabled build.

MAX_EST = 20000         # rows a join tree may produce
MAX_WORK = 300000       # rows touched, summed over every join and sub-query
MAX_NONEQUI = 10000     # rows compared by a join without an equality
SUBPLAN_COST = 60       # what one execution of a sub-plan costs, in rows
WRAP_ABOVE = 200        # results possibly longer than this are hashed


class Rel(object):
    """A FROM item: a table, a derived table, a function, VALUES, a CTE."""

    def __init__(self, alias, cols, rows, table=None):
        self.alias = alias
        self.cols = cols
        self.rows = max(1, int(rows))
        self.table = table

    def ref(self, col):
        return '%s.%s' % (self.alias, col.name)


class Key(object):
    """A GROUP BY key: its SQL, its type, and the column if it is one."""

    def __init__(self, sql, typ, col=None, nd=50):
        self.sql = sql
        self.type = typ
        self.col = col
        self.nd = nd


class Level(object):
    """One SELECT being built."""

    def __init__(self, outer, loops, depth, ctes):
        self.outer = outer          # [(sql, Col)] visible from enclosing levels
        self.loops = loops          # how often this SELECT runs
        self.depth = depth
        self.ctes = ctes            # [Rel-templates] visible CTEs
        self.rels = []
        self.groups = []            # comma groups: [[rels], [names]]
        self.from_parts = []
        self.preds = []             # conditions that must be in WHERE
        self.est = 1
        self.work = 0
        self.correlated = False


class Ctx(object):
    """What an expression may use."""

    def __init__(self, lv, rels, grouped=None, fd=None, agg_ok=False,
                 win_ok=False, sub_ok=True, outer=None, est=1):
        self.lv = lv
        self.rels = rels
        self.grouped = grouped      # None, or [Key] (may be empty)
        self.fd = fd or []          # rels whose columns a GROUP BY on their key allows
        self.agg_ok = agg_ok
        self.win_ok = win_ok
        self.sub_ok = sub_ok
        self.outer = outer if outer is not None else (lv.outer if lv else [])
        self.est = est              # rows the expression is evaluated for
        self.corr_ok = True         # correlated sub-queries allowed

    def inside_agg(self):
        # No outer columns: an aggregate of outer columns only belongs to
        # the outer query.
        return Ctx(self.lv, self.rels, None, None, False, False, False,
                   [], self.est)

    def plain(self):
        c = Ctx(self.lv, self.rels, self.grouped, self.fd, self.agg_ok,
                False, self.sub_ok, self.outer, self.est)
        c.corr_ok = self.corr_ok
        return c


class Sel(object):
    """A generated query: its SQL (with literal placeholders), the types and
    names of its columns, what is known about them, and its size."""

    def __init__(self, sql, types, names, cols, est, single_row=False,
                 total=False, work=0):
        self.sql = sql
        self.types = types
        self.names = names
        self.cols = cols            # [Col] metadata for use as a FROM item
        self.est = max(1, int(est))
        self.single_row = single_row
        self.total = total          # ends in a total ORDER BY
        self.work = work
        self.has_srf = False


PLANNER_SWITCHES = [
    'enable_hashjoin = off', 'enable_mergejoin = off', 'enable_nestloop = off',
    'enable_hashagg = off', 'enable_sort = off', 'enable_indexscan = off',
    'enable_bitmapscan = off', 'enable_seqscan = off', 'enable_material = off',
    'enable_memoize = off', 'enable_incremental_sort = off',
    "work_mem = '64kB'", 'from_collapse_limit = 1', 'join_collapse_limit = 1',
    'enable_indexonlyscan = off', 'enable_presorted_aggregate = off',
]

MISTAKES = ['type', 'column', 'alias', 'func', 'cast', 'divzero', 'subrows',
            'ambiguous', 'agg_where', 'win_where', 'overflow', 'regex', 'json',
            'srf_where', 'order_pos', 'syntax', 'limit', 'ungrouped',
            'setop_cols', 'nested_agg']


class Gen(object):

    def __init__(self, seed):
        self.r = random.Random(seed)
        self.alias_n = 0
        self.lits = []
        self.mistake = None

    # -- randomness ---------------------------------------------------------

    def pr(self, p):
        return self.r.random() < p

    def ch(self, seq):
        return seq[self.r.randrange(len(seq))]

    def wch(self, pairs):
        total = 0
        for w, _ in pairs:
            total += w
        x = self.r.random() * total
        for w, v in pairs:
            x -= w
            if x < 0:
                return v
        return pairs[-1][1]

    def rint(self, a, b):
        return self.r.randint(a, b)

    def alias(self, prefix):
        self.alias_n += 1
        return '%s%d' % (prefix, self.alias_n)

    # -- literals -----------------------------------------------------------

    def lit(self, sql, bind, typ, bare=False):
        """A constant that a bind variant may replace by a parameter."""
        self.lits.append((sql, bind, typ, bare))
        return '\x01%d\x02' % (len(self.lits) - 1)

    def render(self, text, param=None):
        out = []
        i = 0
        while True:
            j = text.find('\x01', i)
            if j < 0:
                out.append(text[i:])
                break
            out.append(text[i:j])
            k = text.find('\x02', j)
            n = int(text[j + 1:k])
            sql, bind, typ, bare = self.lits[n]
            if param is not None and n == param:
                out.append('$1' if bare else '$1::%s' % SQLNAME.get(typ, typ))
            else:
                out.append(sql)
            i = k + 1
        return ''.join(out)

    def lits_in(self, text):
        found = []
        i = 0
        while True:
            j = text.find('\x01', i)
            if j < 0:
                return found
            k = text.find('\x02', j)
            n = int(text[j + 1:k])
            if n not in found:
                found.append(n)
            i = k + 1

    def int_lit(self, v, bare=False):
        sql = str(v) if v >= 0 else '(%d)' % v
        return self.lit(sql, str(v), INT4, bare)

    def text_lit(self, s, bare=False):
        return self.lit("'" + s.replace("'", "''") + "'", s, TEXT, bare)

    def ts_lit(self, s, bare=False):
        if bare:
            return self.lit("'%s'" % s, s, TSTZ, True)
        return self.lit("timestamptz '%s'" % s, s, TSTZ)

    def sample_lit(self, col, bare=True):
        """A constant for comparing with col."""
        t = col.type
        if col.samples and t in (INT4, INT8):
            return self.int_lit(self.ch(col.samples), bare)
        if col.samples and t == NUM:
            v = self.ch(col.samples)
            return self.lit(v, v, NUM, bare)
        if col.samples and t == FLOAT4:
            v = self.ch(col.samples)
            return self.lit(v, v, FLOAT4, bare)
        if col.samples and t in (TEXT, BPCHAR):
            return self.text_lit(self.ch(col.samples), bare)  # compared with col
        if col.samples and t == TSTZ:
            return self.ts_lit(self.ch(col.samples), bare)
        if col.samples and t == STATUS:
            v = self.ch(col.samples)
            return self.lit("'%s'" % v, v, STATUS, bare)
        return self.const(t)

    def const(self, t):
        if self.pr(0.03):
            return 'NULL::%s' % SQLNAME[t]
        if t == INT4:
            return self.int_lit(self.ch([0, 1, 2, 3, 5, 7, 10, 12, 42, 100, 250, 500, 1000, -1, -7]))
        if t == INT8:
            v = self.ch([0, 1, 2, 40, 1000, 4000, 3000000000])
            return self.lit('%d::bigint' % v, str(v), INT8)
        if t == NUM:
            v = self.ch(['0.5', '1.00', '2', '12.50', '99.99', '250', '1000.25', '0.001', '-3.5'])
            sql = v if not v.startswith('-') else '(%s)' % v
            return self.lit(sql, v, NUM)
        if t == FLOAT8:
            v = self.ch(['0.5', '1.5', '2', '1e3', '-0.25', '3.14159', '1e-3'])
            return self.lit("float8 '%s'" % v, v, FLOAT8)
        if t == FLOAT4:
            v = self.ch(['0.5', '2.5', '10', '39.9'])
            return self.lit("real '%s'" % v, v, FLOAT4)
        if t == TEXT:
            v = self.ch(['US', 'red', 'blue', 'Customer 1', '', 'x', 'vip', 'gift wrap', 'Audio',
                         'SKU-00042', 'a-b-c', 'Ünïcødé'])
            return self.lit("'%s'::text" % v, v, TEXT)
        if t == BPCHAR:
            v = self.ch(COUNTRIES)
            return self.lit("'%s'::char(2)" % v, v, BPCHAR)
        if t == BOOL:
            v = self.ch(['true', 'false'])
            return self.lit(v, v, BOOL)
        if t == TSTZ:
            return self.ts_lit(self.ch(TS_2025 + TS_2024))
        if t == INTERVAL:
            v = self.ch(['1 day', '2 hours 11 minutes', '7 days', '1 mon', '3 days 12:00:00',
                         '00:30:00', '1 year', '-2 days'])
            return self.lit("interval '%s'" % v, v, INTERVAL)
        if t == DATE:
            v = self.ch(['2025-01-01', '2025-02-14', '2025-06-30', '2024-03-01', '2025-12-31'])
            return self.lit("date '%s'" % v, v, DATE)
        if t == JSONB:
            v = self.ch(['{"color": "red"}', '[1, 2, 3]', '"en"', 'null', '{"age": 30, "langs": ["en"]}',
                         '{}', '{"rating": 2.5, "color": "blue"}', '[]', '42'])
            return self.lit("'%s'::jsonb" % v, v, JSONB)
        if t == TEXTARR:
            return self.ch(["ARRAY['vip']", "ARRAY['wholesale', 'net30']", "'{}'::text[]",
                            "ARRAY['vip', 'net30', NULL]", "'{en,de}'::text[]"])
        if t == INTARR:
            return self.ch(['ARRAY[1, 2, 3]', "'{5,7,12}'::int[]", 'ARRAY[]::int[]',
                            'ARRAY[2, NULL, 4]', 'ARRAY[100, 200]'])
        if t == STATUS:
            v = self.ch(STATUSES)
            return self.lit("'%s'::order_status" % v, v, STATUS)
        raise ValueError(t)

    # -- columns in scope ---------------------------------------------------

    def refs(self, ctx, t, outer=True):
        """Column references (sql, Col) usable for type t."""
        want = COMPAT[t]
        out = []
        if ctx.grouped is not None:
            for k in ctx.grouped:
                if k.type in want:
                    out.append((k.sql, k.col))
            for rel in ctx.fd:
                for c in rel.cols:
                    if c.type in want:
                        out.append((rel.ref(c), c))
        else:
            for rel in ctx.rels:
                for c in rel.cols:
                    if c.type in want:
                        out.append((rel.ref(c), c))
        if outer and ctx.outer and (not out or self.pr(0.25)):
            for sql, c in ctx.outer:
                if c.type in want:
                    out.append((sql, c))
        return out

    def leaf(self, ctx, t):
        opts = self.refs(ctx, t)
        if opts and self.pr(0.8):
            sql, col = self.ch(opts)
            if col is not None and col.kind == 'note':
                # 41 notes are 3,000 characters long: inside expressions
                # they would be copied, split and concatenated per row
                return 'left(%s, 30)' % sql
            return sql
        if ctx.agg_ok and self.pr(0.6):
            got = self.aggregate(ctx, t, 2)
            if got:
                return got
        return self.const(t)

    def col_of(self, ctx, types, pred=None, outer=True):
        """A (sql, Col) of one of types from the current level, or None."""
        opts = []
        for t in types:
            for sql, c in self.refs(ctx, t, outer=False):
                if c is not None and (pred is None or pred(c)):
                    opts.append((sql, c))
        if outer and ctx.outer and self.pr(0.2):
            for sql, c in ctx.outer:
                if c.type in types and (pred is None or pred(c)):
                    opts.append((sql, c))
        if not opts:
            return None
        return self.ch(opts)

    # -- expressions --------------------------------------------------------

    def expr(self, ctx, t, d=0):
        if d >= 4 or self.pr([0.3, 0.45, 0.65, 0.85][d]):
            return self.leaf(ctx, t)
        prods = self.productions(ctx, t, d)
        f = self.wch(prods)
        got = f()
        if got is None:
            return self.leaf(ctx, t)
        return got

    def common(self, ctx, t, d):
        """Productions every type has."""
        e = lambda: self.expr(ctx, t, d + 1)
        p = [
            (2, lambda: 'CASE WHEN %s THEN %s ELSE %s END' % (self.bool_expr(ctx, d + 1), e(), e())),
            (1, lambda: 'CASE WHEN %s THEN %s WHEN %s THEN %s END' % (
                self.bool_expr(ctx, d + 1), e(), self.bool_expr(ctx, d + 1), e())),
            (2, lambda: 'COALESCE(%s, %s)' % (e(), e())),
            (1, lambda: 'NULLIF(%s, %s)' % (e(), e())),
        ]
        if t in MINMAX_TYPES and t not in (TEXTARR, INTARR):
            p.append((1, lambda: '%s(%s, %s)' % (self.ch(['GREATEST', 'LEAST']), e(), e())))
        if t not in (BOOL, JSONB, TEXTARR, INTARR):
            p.append((1, lambda: self.simple_case(ctx, t, d)))
        if ctx.sub_ok and d <= 2:
            p.append((2, lambda: self.scalar_subquery(ctx, t, d)))
        if ctx.agg_ok:
            p.append((6, lambda: self.aggregate(ctx, t, d)))
        if ctx.win_ok:
            p.append((3, lambda: self.window(ctx, t, d)))
        return p

    def simple_case(self, ctx, t, d):
        c = self.col_of(ctx, [INT4, TEXT, BPCHAR, STATUS], lambda c: c.samples)
        if c is None:
            return None
        sql, col = c
        arms = []
        for _ in range(self.rint(1, 3)):
            arms.append('WHEN %s THEN %s' % (self.sample_lit(col, False), self.expr(ctx, t, d + 1)))
        tail = ' ELSE %s' % self.expr(ctx, t, d + 1) if self.pr(0.6) else ''
        return 'CASE %s %s%s END' % (sql, ' '.join(arms), tail)

    def productions(self, ctx, t, d):
        e = lambda tt: self.expr(ctx, tt, d + 1)
        p = self.common(ctx, t, d)
        if t == INT4:
            p += [
                (3, lambda: '(%s %s %s)' % (e(INT4), self.ch(['+', '-']), e(INT4))),
                (1, lambda: '(%s * %s)' % (e(INT4), self.int_lit(self.rint(-3, 7)))),
                (1, lambda: '(%s / %s)' % (e(INT4), self.ch([self.int_lit(self.rint(1, 9)),
                                                              'NULLIF(%s, 0)' % e(INT4)]))),
                (1, lambda: '(%s %% %s)' % (e(INT4), self.int_lit(self.rint(2, 13)))),
                (1, lambda: 'abs(%s)' % e(INT4)),
                (1, lambda: '(- %s)' % e(INT4)),
                (2, lambda: '%s(%s)' % (self.ch(['length', 'char_length', 'octet_length', 'ascii', 'bit_length']), e(TEXT))),
                (1, lambda: 'strpos(%s, %s)' % (e(TEXT), self.text_lit(self.ch(['1', 'o', 'e', '-', ' '])))),
                (1, lambda: 'position(%s in %s)' % (self.text_lit(self.ch(['r', '0', '@'])), e(TEXT))),
                (2, lambda: 'extract(%s from %s)::int' % (self.ch(['year', 'month', 'day', 'dow', 'hour', 'doy', 'isodow', 'week', 'quarter']), e(TSTZ))),
                (1, lambda: 'date_part(%s, %s)::int' % (self.text_lit(self.ch(['minute', 'day', 'month'])), e(TSTZ))),
                (1, lambda: 'cardinality(%s)' % e(self.ch([TEXTARR, INTARR]))),
                (1, lambda: 'array_length(%s, 1)' % e(self.ch([TEXTARR, INTARR]))),
                (1, lambda: 'array_position(%s, %s)' % (e(TEXTARR), self.text_lit(self.ch(['vip', 'net30', 'x'])))),
                (2, lambda: self.json_int(ctx, d)),
                (1, lambda: '(%s %s %s)' % (e(INT4), self.ch(['&', '|', '#']), e(INT4))),
                (1, lambda: '(%s << %s)' % (e(INT4), self.int_lit(self.rint(0, 4)))),
                (1, lambda: 'width_bucket(%s, 0, %s, %s)' % (e(NUM), self.ch(['10', '500', '1000']), self.rint(2, 10))),
                (1, lambda: '(%s)::int' % self.bool_expr(ctx, d + 1)),
                (1, lambda: '(%s - %s)' % (e(DATE), e(DATE))),
                (1, lambda: '%s(%s, %s)' % (self.ch(['num_nulls', 'num_nonnulls']), e(self.ch([INT4, TEXT, TSTZ])), e(JSONB))),
                (1, lambda: 'gcd(%s, %s)' % (e(INT4), e(INT4))),
                (1, lambda: 'round(%s)::int' % e(NUM)),
                (1, lambda: 'sign(%s)::int' % e(INT4)),
                (1, lambda: 'scale(%s)' % e(NUM)),
            ]
        elif t == INT8:
            p += [
                (3, lambda: '(%s %s %s)' % (e(INT8), self.ch(['+', '-']), e(INT8))),
                (1, lambda: '(%s * %s)' % (e(INT8), e(INT4))),
                (1, lambda: '(%s / NULLIF(%s, 0))' % (e(INT8), e(INT8))),
                (1, lambda: '(%s %% %s)' % (e(INT8), self.int_lit(self.rint(2, 17)))),
                (2, lambda: e(INT4)),
                (1, lambda: '(%s)::bigint' % e(self.ch([INT4, NUM, TEXT]) if self.pr(0.1) else INT4)),
                (1, lambda: 'extract(epoch from %s)::bigint' % e(TSTZ)),
                (1, lambda: 'hashtext(%s)::bigint' % e(TEXT)),
            ]
        elif t == NUM:
            p += [
                (3, lambda: '(%s %s %s)' % (e(NUM), self.ch(['+', '-', '*']), e(NUM))),
                (1, lambda: '(%s / NULLIF(%s, 0))' % (e(NUM), e(NUM))),
                (2, lambda: 'round(%s, %d)' % (e(NUM), self.rint(0, 3))),
                (1, lambda: 'round((%s)::numeric)' % e(NUM)),
                (1, lambda: 'trunc(%s, %d)' % (e(NUM), self.rint(-1, 2))),
                (1, lambda: '%s((%s)::numeric)' % (self.ch(['ceil', 'floor', 'abs', 'sign', 'trim_scale']), e(NUM))),
                (1, lambda: 'mod(%s, %s)' % (e(NUM), self.lit('7.5', '7.5', NUM))),
                (1, lambda: 'sqrt(abs((%s)::numeric))' % e(NUM)),
                (1, lambda: 'power((%s)::numeric, 2)' % e(NUM)),
                (2, lambda: 'extract(%s from %s)' % (self.ch(['epoch', 'day', 'hour', 'minute']), e(self.ch([INTERVAL, TSTZ])))),
                (2, lambda: self.json_num(ctx, d)),
                (1, lambda: '(%s)::numeric(12,2)' % e(FLOAT8)),
                (1, lambda: 'div(%s, %s)' % (e(NUM), self.lit('3', '3', NUM))),
                (1, lambda: '%s::numeric' % e(INT8)),
            ]
        elif t == FLOAT8:
            p += [
                (2, lambda: '(%s %s %s)' % (e(FLOAT8), self.ch(['+', '-', '*']), e(FLOAT8))),
                (1, lambda: '(%s / NULLIF(%s, 0))' % (e(FLOAT8), e(FLOAT8))),
                (1, lambda: '%s(abs(%s))' % (self.ch(['sqrt', 'cbrt']), e(FLOAT8))),
                (1, lambda: '%s(1 + abs(%s))' % (self.ch(['ln', 'log10', 'log']), e(FLOAT8))),
                (1, lambda: '%s(%s)' % (self.ch(['degrees', 'radians', 'floor', 'ceil', 'abs', 'sin', 'atan']), e(FLOAT8))),
                (1, lambda: '(%s)::float8' % e(self.ch([NUM, INT4, FLOAT4]))),
                (1, lambda: 'date_part(%s, %s)' % (self.text_lit(self.ch(['epoch', 'dow', 'hour'])), e(TSTZ))),
                (1, lambda: 'power(abs(%s), %s)' % (e(FLOAT8), self.ch(['0.5', '2', '3']))),
                (1, lambda: '(%s)::float8' % e(FLOAT4)),
            ]
        elif t == FLOAT4:
            p += [
                (2, lambda: '(%s * %s)' % (e(FLOAT4), self.const(FLOAT4))),
                (1, lambda: '(%s)::real' % e(self.ch([NUM, INT4]))),
                (1, lambda: 'abs(%s)' % e(FLOAT4)),
            ]
        elif t == TEXT:
            p += [
                (3, lambda: '(%s || %s)' % (e(TEXT), e(self.ch([TEXT, TEXT, INT4, NUM, STATUS])))),
                (2, lambda: '%s(%s)' % (self.ch(['upper', 'lower', 'initcap', 'reverse', 'md5', 'btrim', 'ltrim', 'rtrim', 'quote_literal', 'quote_ident']), e(TEXT))),
                (2, lambda: 'substr(%s, %d, %d)' % (e(TEXT), self.rint(1, 6), self.rint(0, 8))),
                (1, lambda: '%s(%s, %d)' % (self.ch(['left', 'right']), e(TEXT), self.rint(-3, 8))),
                (1, lambda: 'replace(%s, %s, %s)' % (e(TEXT), self.text_lit(self.ch(['o', 'Customer ', '-', 'e'])), self.text_lit(self.ch(['0', '', '_', 'E'])))),
                (1, lambda: 'translate(%s, %s, %s)' % (e(TEXT), self.text_lit('aeiou'), self.text_lit(self.ch(['AEIOU', '12', ''])))),
                (1, lambda: '%s(%s, %d, %s)' % (self.ch(['lpad', 'rpad']), e(TEXT), self.rint(0, 14), self.text_lit(self.ch(['*', '-=', ' '])))),
                (1, lambda: 'repeat(left(%s, 40), %d)' % (e(TEXT), self.rint(0, 3))),
                (1, lambda: 'split_part(%s, %s, %d)' % (e(TEXT), self.text_lit(self.ch([' ', '@', '-', '.'])), self.ch([-2, -1, 1, 2, 3]))),
                (1, lambda: 'regexp_replace(%s, %s, %s%s)' % (e(TEXT), self.text_lit(self.ch(['[0-9]+', '^(.)', 'e(.)', '[aeiou]'])), self.text_lit(self.ch(['#', '<\\1>', ''])), self.ch(['', ", 'g'"]))),
                (1, lambda: 'substring(%s from %s)' % (e(TEXT), self.text_lit(self.ch(['[0-9]+', '^.', '@(.*)$'])))),
                (2, lambda: 'to_char(%s, %s)' % (e(TSTZ), self.text_lit(self.ch(['YYYY-MM', 'Dy DD Mon HH24:MI', 'YYYY "Q"Q', 'IYYY-IW', 'HH12:MI AM', 'FMMonth FMDD'])))),
                (1, lambda: 'to_char(%s, %s)' % (e(NUM), self.text_lit(self.ch(['FM999990.00', '000000', '9,999.9', 'S999'])))),
                (1, lambda: 'concat(%s, %s, %s)' % (e(TEXT), e(INT4), e(self.ch([TEXT, TSTZ, BOOL])))),
                (1, lambda: 'concat_ws(%s, %s, %s)' % (self.text_lit(self.ch(['-', ', ', '/'])), e(TEXT), e(TEXT))),
                (1, lambda: 'format(%s, %s, %s)' % (self.text_lit(self.ch(['%s-%s', '[%s|%s]', '%2$s %1$s', '%L|%s'])), e(TEXT), e(INT4))),
                (3, lambda: '(%s)::text' % e(self.ch([INT4, INT8, NUM, TSTZ, INTERVAL, DATE, BOOL, JSONB, TEXTARR, INTARR, STATUS, FLOAT8]))),
                (2, lambda: self.json_text(ctx, d)),
                (1, lambda: 'array_to_string(%s, %s%s)' % (e(self.ch([TEXTARR, INTARR])), self.text_lit(self.ch([',', ' ', '|'])), self.ch(['', ", '*'"]))),
                (1, lambda: 'to_hex(%s)' % e(INT4)),
                (1, lambda: 'chr(65 + abs(%s) %% 26)' % e(INT4)),
                (1, lambda: 'overlay(%s placing %s from %d for %d)' % (e(TEXT), self.text_lit('##'), self.rint(1, 4), self.rint(0, 3))),
                (1, lambda: 'jsonb_typeof(%s)' % e(JSONB)),
                (1, lambda: 'encode(sha256(convert_to(%s, %s)), %s)' % (e(TEXT), self.text_lit('UTF8'), self.text_lit('hex'))),
                (1, lambda: 'pg_typeof(%s)::text' % e(self.ch([INT4, NUM, TEXT, TSTZ]))),
            ]
        elif t == BPCHAR:
            p += [(1, lambda: "(%s)::char(2)" % e(TEXT))]
        elif t == BOOL:
            return [(1, lambda: '(%s)' % self.bool_expr(ctx, d))]
        elif t == TSTZ:
            p += [
                (3, lambda: '(%s %s %s)' % (e(TSTZ), self.ch(['+', '-']), e(INTERVAL))),
                (2, lambda: 'date_trunc(%s, %s)' % (self.text_lit(self.ch(['month', 'day', 'week', 'quarter', 'hour', 'year'])), e(TSTZ))),
                (1, lambda: '(%s)::timestamptz' % e(DATE)),
                (1, lambda: 'date_bin(%s, %s, %s)' % (self.lit("interval '%s'" % self.ch(['15 minutes', '1 day', '6 hours']), '1 day', INTERVAL), e(TSTZ), self.ts_lit('2025-01-01 00:00:00+00'))),
                (1, lambda: 'to_timestamp(%s)' % self.lit(str(1735689600 + 3600 * self.rint(0, 8000)), '1735689600', INT8)),
                (1, lambda: 'make_timestamptz(2025, %d, %d, %d, 30, 0, %s)' % (self.rint(1, 12), self.rint(1, 28), self.rint(0, 23), self.text_lit('UTC'))),
                (1, lambda: '(%s + %s)' % (e(DATE), self.ch(["time '12:30'", "time '00:00'"]))),
            ]
        elif t == INTERVAL:
            p += [
                (3, lambda: '(%s - (%s)::timestamptz)' % (e(TSTZ), e(TSTZ))),
                (1, lambda: '(%s * %s)' % (e(INTERVAL), self.ch([self.int_lit(self.rint(-2, 5)), self.lit('1.5', '1.5', NUM)]))),
                (1, lambda: '(%s / %d)' % (e(INTERVAL), self.rint(1, 4))),
                (1, lambda: '(%s %s %s)' % (e(INTERVAL), self.ch(['+', '-']), e(INTERVAL))),
                (1, lambda: '%s(%s)' % (self.ch(['justify_days', 'justify_hours', 'justify_interval']), e(INTERVAL))),
                (1, lambda: 'age(%s, %s)' % (e(TSTZ), e(TSTZ))),
                (1, lambda: 'make_interval(days => %s)' % e(INT4)),
                (1, lambda: 'date_trunc(%s, %s)' % (self.text_lit(self.ch(['day', 'hour', 'month'])), e(INTERVAL))),
            ]
        elif t == DATE:
            p += [
                (3, lambda: '(%s)::date' % e(TSTZ)),
                (2, lambda: '(%s %s %s)' % (e(DATE), self.ch(['+', '-']), e(INT4))),
                (1, lambda: 'make_date(2025, %d, %d)' % (self.rint(1, 12), self.rint(1, 28))),
            ]
        elif t == JSONB:
            p += self.json_productions(ctx, d)
        elif t == TEXTARR:
            p += [
                (2, lambda: 'ARRAY[(%s)::text, %s]' % (e(TEXT), e(TEXT))),
                (1, lambda: 'array_append(%s, (%s)::text)' % (e(TEXTARR), e(TEXT))),
                (1, lambda: 'array_prepend((%s)::text, %s)' % (e(TEXT), e(TEXTARR))),
                (1, lambda: '(%s || %s)' % (e(TEXTARR), e(TEXTARR))),
                (1, lambda: 'string_to_array(left(%s, 40), %s)' % (e(TEXT), self.text_lit(self.ch([' ', '@', '-'])))),
                (1, lambda: 'regexp_split_to_array(left(%s, 40), %s)' % (e(TEXT), self.text_lit(self.ch(['[ @.]', 'e', '[0-9]'])))),
                (1, lambda: 'array_remove(%s, %s)' % (e(TEXTARR), self.text_lit(self.ch(['vip', 'net30'])))),
                (1, lambda: '(%s)[1:%d]' % (e(TEXTARR), self.rint(1, 2))),
                (1, lambda: 'array_replace(%s, %s, %s)' % (e(TEXTARR), self.text_lit('vip'), self.text_lit('VIP'))),
            ]
            if ctx.sub_ok and d <= 1:
                p.append((1, lambda: self.array_subquery(ctx, TEXT, d)))
        elif t == INTARR:
            p += [
                (2, lambda: 'ARRAY[%s, %s, %s]' % (e(INT4), e(INT4), e(INT4))),
                (1, lambda: 'array_append(%s, %s)' % (e(INTARR), e(INT4))),
                (1, lambda: '(%s || %s)' % (e(INTARR), e(INTARR))),
                (1, lambda: "string_to_array(%s, ',', '')::int[]" % self.text_lit(self.ch(['1,2,3', '5,,7', '42']))),
                (1, lambda: 'array_positions(%s, %s)' % (e(TEXTARR), self.text_lit('vip'))),
                (1, lambda: '(%s)[2:3]' % e(INTARR)),
                (1, lambda: 'array_remove(%s, %s)' % (e(INTARR), e(INT4))),
                (1, lambda: 'trim_array(%s || 0, 1)' % e(INTARR)),
            ]
            if ctx.sub_ok and d <= 1:
                p.append((1, lambda: self.array_subquery(ctx, INT4, d)))
        elif t == STATUS:
            p += [
                (1, lambda: '(%s)::order_status' % self.text_lit(self.ch(STATUSES))),
                (1, lambda: '%s(NULL::order_status)' % self.ch(['enum_first', 'enum_last'])),
            ]
        return p

    # -- jsonb ----------------------------------------------------------------

    def json_col(self, ctx):
        c = self.col_of(ctx, [JSONB], lambda c: c.kind in JSON_KEYS)
        return c

    def json_keyed(self, ctx, d):
        """(sql, keys) of a jsonb value whose keys are known."""
        c = self.json_col(ctx)
        if c is None:
            return (self.lit('\'{"color": "red", "rating": 3.5}\'::jsonb', '{"color": "red", "rating": 3.5}', JSONB),
                    ['color', 'rating'])
        return (c[0], JSON_KEYS[c[1].kind])

    def json_int(self, ctx, d):
        j, keys = self.json_keyed(ctx, d)
        if 'age' in keys and self.pr(0.6):
            return '(%s->>%s)::int' % (j, self.text_lit('age'))
        if 'langs' in keys:
            return 'jsonb_array_length(%s->%s)' % (j, self.text_lit('langs'))
        return '(%s->>%s)::numeric::int' % (j, self.text_lit('rating'))

    def json_num(self, ctx, d):
        j, keys = self.json_keyed(ctx, d)
        if 'rating' in keys:
            return '(%s->>%s)::numeric' % (j, self.text_lit('rating'))
        return '(%s->%s)::numeric' % (j, self.text_lit('age'))

    def json_text(self, ctx, d):
        j, keys = self.json_keyed(ctx, d)
        k = self.ch(keys + ['missing'])
        f = self.rint(0, 3)
        if f == 0:
            return '(%s->>%s)' % (j, self.text_lit(k))
        if f == 1 and 'langs' in keys:
            return "(%s #>> '{langs,%d}')" % (j, self.rint(0, 2))
        if f == 2:
            return "jsonb_path_query_first(%s, '$.%s')::text" % (j, k)
        return '(%s->%s)::text' % (j, self.text_lit(k))

    def json_productions(self, ctx, d):
        e = lambda tt: self.expr(ctx, tt, d + 1)

        def keyed(fmt):
            j, keys = self.json_keyed(ctx, d)
            return fmt(j, keys)
        return [
            (3, lambda: keyed(lambda j, ks: '(%s->%s)' % (j, self.text_lit(self.ch(ks + ['nope']))))),
            (1, lambda: keyed(lambda j, ks: "(%s #> '{%s}')" % (j, self.ch(['langs', 'langs,0', 'color'])))),
            (1, lambda: keyed(lambda j, ks: '(%s - %s)' % (j, self.text_lit(self.ch(ks)))))
             ,
            (1, lambda: '(%s || %s)' % (e(JSONB), e(JSONB))),
            (2, lambda: 'jsonb_build_object(%s, %s, %s, %s)' % (
                self.text_lit(self.ch(['a', 'k', 'id'])), e(self.ch([INT4, TEXT, NUM, BOOL])),
                self.text_lit(self.ch(['b', 'v'])), e(self.ch([TSTZ, TEXT, JSONB, TEXTARR])))),
            (1, lambda: 'jsonb_build_array(%s, %s)' % (e(self.ch([INT4, TEXT])), e(self.ch([NUM, JSONB, STATUS])))),
            (2, lambda: 'to_jsonb(%s)' % e(self.ch([INT4, TEXT, NUM, TSTZ, TEXTARR, BOOL, INTERVAL]))),
            (1, lambda: keyed(lambda j, ks: "jsonb_set(%s, '{%s}', %s)" % (j, self.ch(ks), e(JSONB)))),
            (1, lambda: 'jsonb_strip_nulls(%s)' % e(JSONB)),
            (1, lambda: keyed(lambda j, ks: "jsonb_path_query_first(%s, %s)" % (j, self.lit("'$.%s'" % self.ch(ks), '$.' + ks[0], 'jsonpath')))),
            (1, lambda: keyed(lambda j, ks: "jsonb_path_query_array(%s, '$.* ? (@ != null)')" % j)),
            (1, lambda: self.whole_row_json(ctx)),
        ]

    def whole_row_json(self, ctx):
        if ctx.grouped is not None:
            return None
        rels = [r for r in ctx.rels if r.table]
        if not rels:
            return None
        return 'to_jsonb(%s)' % self.ch(rels).alias

    # -- booleans -------------------------------------------------------------

    def bool_expr(self, ctx, d=0):
        if d >= 3 or self.pr([0.35, 0.55, 0.8][d]):
            return self.predicate(ctx, d)
        k = self.wch([(3, 'and'), (3, 'or'), (1, 'not'), (1, 'case')])
        if k == 'and':
            return '(%s AND %s)' % (self.bool_expr(ctx, d + 1), self.bool_expr(ctx, d + 1))
        if k == 'or':
            return '(%s OR %s)' % (self.bool_expr(ctx, d + 1), self.bool_expr(ctx, d + 1))
        if k == 'not':
            return 'NOT %s' % self.bool_expr(ctx, d + 1)
        return 'CASE WHEN %s THEN %s ELSE %s END' % (
            self.bool_expr(ctx, d + 1), self.predicate(ctx, d + 1), self.predicate(ctx, d + 1))

    def predicate(self, ctx, d):
        p = [
            (12, lambda: self.p_compare(ctx, d)),
            (3, lambda: self.p_between(ctx, d)),
            (3, lambda: self.p_in_list(ctx, d)),
            (3, lambda: self.p_like(ctx, d)),
            (3, lambda: self.p_null(ctx, d)),
            (2, lambda: self.p_distinct(ctx, d)),
            (2, lambda: self.p_array(ctx, d)),
            (2, lambda: self.p_json(ctx, d)),
            (2, lambda: self.p_ts_range(ctx, d)),
            (1, lambda: self.p_row(ctx, d)),
            (1, lambda: self.p_bool_col(ctx, d)),
            (1, lambda: self.p_is_bool(ctx, d)),
            (1, lambda: 'starts_with(%s, %s)' % (self.expr(ctx, TEXT, d + 1), self.text_lit(self.ch(['user1', 'Customer 4', 'SKU-001', 'P', 'gift'])))),
        ]
        if ctx.sub_ok and d <= 2:
            p += [(3, lambda: self.p_exists(ctx, d)),
                  (3, lambda: self.p_in_sub(ctx, d)),
                  (1, lambda: self.p_any_sub(ctx, d))]
        if ctx.agg_ok:
            p.append((4, lambda: '(%s %s %s)' % (self.aggregate(ctx, INT8, d) or 'count(*)', self.ch(['>', '>=', '<', '=']), self.int_lit(self.ch([0, 1, 2, 5, 10, 50]))) if self.pr(0.5) else self.p_compare(ctx, d)))
        if ctx.win_ok:
            p.append((1, lambda: '(%s %s %s)' % (self.window(ctx, INT8, d) or 'row_number() OVER ()', self.ch(['<=', '>']), self.int_lit(self.rint(1, 4)))))
        got = self.wch(p)()
        if got is None:
            return self.p_compare(ctx, d)
        return got

    def p_compare(self, ctx, d):
        op = self.ch(['=', '<>', '<', '<=', '>', '>=', '=', '!='])
        if self.pr(0.65):
            c = self.col_of(ctx, [INT4, INT8, NUM, FLOAT4, TEXT, BPCHAR, TSTZ, STATUS], lambda c: c.samples)
            if c is not None:
                sql, col = c
                if self.pr(0.15):
                    sql = self.expr(ctx, col.type if col.type != BPCHAR else TEXT, d + 1)
                return '%s %s %s' % (sql, op, self.sample_lit(col))
        t = self.wch(CMP_TYPES)
        if t in (BOOL, JSONB, TEXTARR):
            op = self.ch(['=', '<>', '<', '>='])
        return '%s %s %s' % (self.expr(ctx, t, d + 1), op, self.expr(ctx, t, d + 1))

    def p_between(self, ctx, d):
        c = self.col_of(ctx, [INT4, INT8, NUM, TEXT, TSTZ], lambda c: len(c.samples) >= 2)
        if c is None:
            return None
        sql, col = c
        a = self.sample_lit(col, False)
        b = self.sample_lit(col, False)
        kw = self.wch([(5, 'BETWEEN'), (2, 'NOT BETWEEN'), (1, 'BETWEEN SYMMETRIC')])
        return '%s %s %s AND %s' % (sql, kw, a, b)

    def p_in_list(self, ctx, d):
        c = self.col_of(ctx, [INT4, INT8, NUM, TEXT, BPCHAR, STATUS], lambda c: c.samples)
        if c is None:
            return None
        sql, col = c
        items = [self.sample_lit(col, False) for _ in range(self.rint(1, 5))]
        if self.pr(0.1):
            items.append('NULL')
        return '%s %s (%s)' % (sql, self.ch(['IN', 'IN', 'NOT IN']), ', '.join(items))

    def p_like(self, ctx, d):
        c = self.col_of(ctx, [TEXT, BPCHAR], lambda c: c.kind in TEXT_PATTERNS)
        if c is None:
            return 'lower(%s) LIKE %s' % (self.expr(ctx, TEXT, d + 1), self.text_lit(self.ch(['%a%', '_%', '%1', 'p%'])))
        sql, col = c
        k = self.r.randrange(4)
        if k == 0:
            return '%s %s %s' % (sql, self.ch(['LIKE', 'NOT LIKE', 'ILIKE', 'NOT ILIKE']), self.text_lit(self.ch(TEXT_PATTERNS[col.kind])))
        if k == 1:
            return '%s %s %s' % (sql, self.ch(['~', '~*', '!~', '!~*']), self.text_lit(self.ch(REGEXES[col.kind])))
        if k == 2:
            return '%s %s %s' % (sql, self.ch(['SIMILAR TO', 'NOT SIMILAR TO']), self.text_lit(self.ch(['%(1|2)%', 'user[0-9]%', '(Product|Customer) %', '%o%'])))
        return 'regexp_like(%s, %s, %s)' % (sql, self.text_lit(self.ch(REGEXES[col.kind])), self.text_lit(self.ch(['i', 'c'])))

    def p_null(self, ctx, d):
        c = self.col_of(ctx, ALL_TYPES, lambda c: c.nullable)
        if c is None or self.pr(0.3):
            sql = self.expr(ctx, self.wch(OUT_TYPES), d + 1)
        else:
            sql = c[0]
        return '%s %s' % (sql, self.ch(['IS NULL', 'IS NOT NULL']))

    def p_distinct(self, ctx, d):
        t = self.wch(CMP_TYPES)
        return '%s IS %sDISTINCT FROM %s' % (self.expr(ctx, t, d + 1), self.ch(['', 'NOT ']), self.expr(ctx, t, d + 1))

    def p_array(self, ctx, d):
        c = self.col_of(ctx, [TEXTARR])
        arr = c[0] if c else self.expr(ctx, TEXTARR, d + 1)
        if arr.startswith('(SELECT'):
            # ANY ((SELECT ...)) would be ANY over the sub-query's rows
            arr += '::text[]'
        k = self.r.randrange(6)
        if k == 0:
            return '%s @> %s' % (arr, self.const(TEXTARR))
        if k == 1:
            return '%s && %s' % (arr, self.const(TEXTARR))
        if k == 2:
            return '%s <@ %s' % (arr, self.const(TEXTARR))
        if k == 3:
            return '%s = ANY (%s)' % (self.text_lit(self.ch(['vip', 'net30', 'wholesale', 'en'])), arr)
        if k == 4:
            return 'cardinality(%s) %s %d' % (arr, self.ch(['=', '>', '<=']), self.rint(0, 2))
        t = self.ch([INT4, INT4, TEXT])
        lst = self.const(INTARR) if t == INT4 else self.const(TEXTARR)
        return '%s %s %s (%s)' % (self.expr(ctx, t, d + 1), self.ch(['=', '<>', '<', '>=']), self.ch(['ANY', 'ALL', 'SOME']), lst)

    def p_json(self, ctx, d):
        j, keys = self.json_keyed(ctx, d)
        k = self.r.randrange(9)
        if k == 0:
            return '%s ? %s' % (j, self.text_lit(self.ch(keys + ['nope'])))
        if k == 1:
            return '%s %s %s' % (j, self.ch(['?|', '?&']), "ARRAY[%s]" % ', '.join("'%s'" % x for x in keys[:self.rint(1, len(keys))]))
        if k == 2:
            if 'color' in keys:
                v = '{"color": "%s"}' % self.ch(['red', 'green', 'blue', 'black', 'pink'])
            else:
                v = self.ch(['{"newsletter": true}', '{"langs": ["de"]}', '{"age": 30}'])
            return '%s @> %s' % (j, self.lit("'%s'" % v, v, JSONB, True))
        if k == 3:
            if 'age' in keys:
                return '(%s->>%s)::int %s %d' % (j, self.text_lit('age'), self.ch(['>', '<', '=']), self.rint(18, 77))
            return '(%s->>%s)::numeric %s %s' % (j, self.text_lit('rating'), self.ch(['>', '<', '>=']), self.ch(['1.5', '2.5', '4']))
        if k == 4:
            if 'langs' in keys:
                return "%s @? %s" % (j, self.lit("'$.langs[*] ? (@ == \"%s\")'" % self.ch(['de', 'fr', 'ja', 'en']), '$.langs[*] ? (@ == "de")', 'jsonpath'))
            return "%s @? '$.color ? (@ starts with \"b\")'" % j
        if k == 5:
            if 'age' in keys:
                return "%s @@ '$.age > %d'" % (j, self.rint(20, 70))
            return "%s @@ '$.rating >= %d'" % (j, self.rint(1, 4))
        if k == 6:
            return '%s->>%s = %s' % (j, self.text_lit(self.ch(keys)), self.text_lit(self.ch(['red', 'blue', 'true', '30', 'en'])))
        if k == 7:
            return 'jsonb_typeof(%s->%s) = %s' % (j, self.text_lit(self.ch(keys)), self.text_lit(self.ch(['number', 'array', 'string', 'boolean'])))
        return "jsonb_path_exists(%s, '$.%s')" % (j, self.ch(keys))

    def p_ts_range(self, ctx, d):
        c = self.col_of(ctx, [TSTZ], lambda c: c.kind in ('ts2024', 'ts2025'))
        if c is None:
            return None
        sql, col = c
        year = 2024 if col.kind == 'ts2024' else 2025
        m = self.rint(1, 12 if year == 2025 else 5)
        start = '%d-%02d-%02d 00:00:00+00' % (year, m, self.rint(1, 28))
        k = self.r.randrange(4)
        if k == 0:
            span = self.ch(['1 day', '3 days', '7 days', '1 mon', '2 hours'])
            return '(%s >= %s AND %s < %s + %s)' % (sql, self.ts_lit(start, True), sql, self.ts_lit(start), self.lit("interval '%s'" % span, span, INTERVAL))
        if k == 1:
            return '%s %s %s' % (sql, self.ch(['>=', '<', '>']), self.ts_lit(start, True))
        if k == 2:
            return "date_trunc('month', %s) = %s" % (sql, self.ts_lit('%d-%02d-01 00:00:00+00' % (year, m)))
        return '(%s, %s) OVERLAPS (%s, %s)' % (sql, self.ch([sql, "%s + interval '1 day'" % sql]), self.ts_lit(start), self.lit("interval '%s'" % self.ch(['2 days', '1 mon']), '2 days', INTERVAL))

    def p_row(self, ctx, d):
        a = self.col_of(ctx, [INT4, INT8, TEXT, TSTZ, STATUS], lambda c: c.samples)
        b = self.col_of(ctx, [INT4, INT8, TEXT, TSTZ, STATUS], lambda c: c.samples)
        if a is None or b is None:
            return None
        k = self.r.randrange(3)
        if k == 0:
            return '(%s, %s) %s (%s, %s)' % (a[0], b[0], self.ch(['<', '<=', '>', '=', '<>']), self.sample_lit(a[1], False), self.sample_lit(b[1], False))
        if k == 1:
            return 'ROW(%s, %s) IS %sDISTINCT FROM ROW(%s, %s)' % (a[0], b[0], self.ch(['', 'NOT ']), self.sample_lit(a[1], False), self.sample_lit(b[1], False))
        return '(%s, %s) IN ((%s, %s), (%s, %s))' % (a[0], b[0], self.sample_lit(a[1], False), self.sample_lit(b[1], False), self.sample_lit(a[1], False), self.sample_lit(b[1], False))

    def p_bool_col(self, ctx, d):
        c = self.col_of(ctx, [BOOL])
        if c is None:
            j, keys = self.json_keyed(ctx, d)
            if 'newsletter' in keys:
                return '(%s->>%s)::boolean' % (j, self.text_lit('newsletter'))
            return None
        return self.ch(['%s', 'NOT %s'], ) % c[0]

    def p_is_bool(self, ctx, d):
        return '(%s) %s' % (self.predicate(ctx, d + 1), self.ch(['IS TRUE', 'IS NOT TRUE', 'IS FALSE', 'IS NOT FALSE', 'IS UNKNOWN', 'IS NOT UNKNOWN']))

    # -- sub-queries in expressions -------------------------------------------

    def sub_budget(self, ctx, per_exec):
        """Whether a sub-query doing per_exec rows of work may run for every
        row the expression is evaluated for."""
        lv = ctx.lv
        loops = (lv.loops if lv else 1) * max(1, ctx.est)
        return loops * per_exec <= MAX_WORK

    def subctx_outer(self, ctx):
        """The columns a sub-query of ctx may refer to."""
        out = []
        if ctx.grouped is not None:
            for k in ctx.grouped:
                if k.col is not None:
                    out.append((k.sql, k.col))
            for rel in ctx.fd:
                for c in rel.cols:
                    out.append((rel.ref(c), c))
        else:
            for rel in ctx.rels:
                for c in rel.cols:
                    out.append((rel.ref(c), c))
        # two levels up
        for sql, c in ctx.outer:
            out.append((sql, c))
        return out

    def subselect(self, ctx, mode, types, d):
        """A sub-query for an expression of ctx: correlated where the budget
        allows, uncorrelated otherwise."""
        lv = ctx.lv
        outer = self.subctx_outer(ctx)
        evals = (lv.loops if lv else 1) * max(1, ctx.est)
        spent = lv.work if lv else 0
        try_corr = outer and ctx.corr_ok and self.pr(0.6) and (lv is None or lv.depth < 3)
        if try_corr:
            s = self.select(outer, evals, mode, types, (lv.depth if lv else 0) + 1, lv.ctes if lv else [], corr=True)
            if s is not None:
                cost = evals * (SUBPLAN_COST + s.work)
                if cost <= MAX_WORK and spent + cost <= 2 * MAX_WORK:
                    if lv:
                        lv.work += cost
                    return s
        once = mode in ('scalar', 'exists', 'array')
        s = self.select([], 1 if once else evals, mode, types, (lv.depth if lv else 0) + 1, lv.ctes if lv else [], corr=False)
        if s is None:
            return None
        cost = s.work if once else evals * (SUBPLAN_COST + s.work)
        if cost > MAX_WORK or spent + cost > 2 * MAX_WORK:
            return None
        if lv:
            lv.work += cost
        return s

    def scalar_subquery(self, ctx, t, d):
        if self.mistake == 'subrows' and self.pr(0.5):
            self.mistake_done = True
            return '(SELECT ca.id FROM categories ca WHERE ca.id < 5)'
        s = self.subselect(ctx, 'scalar', [t], d)
        if s is None:
            return None
        if t == TEXT:
            # one long note, computed once, may be repeated in every row
            return 'left((%s), 60)' % s.sql
        return '(%s)' % s.sql

    def array_subquery(self, ctx, t, d):
        s = self.subselect(ctx, 'array', [t], d)
        if s is None:
            return None
        return 'ARRAY(%s)' % s.sql

    def p_exists(self, ctx, d):
        s = self.subselect(ctx, 'exists', None, d)
        if s is None:
            return None
        return '%sEXISTS (%s)' % (self.ch(['', '', 'NOT ']), s.sql)

    def p_in_sub(self, ctx, d):
        c = self.col_of(ctx, [INT4, INT8, TEXT, BPCHAR, STATUS, NUM], lambda c: c.domain)
        if c is None:
            return None
        sql, col = c
        t = col.type if col.type != BPCHAR else TEXT
        s = self.subselect_typed(ctx, 'in', t, col, d)
        if s is None:
            return None
        if self.pr(0.15):
            b = self.col_of(ctx, [INT4, TEXT, STATUS, TSTZ])
            if b is not None:
                s2 = self.subselect_typed(ctx, 'in', t, col, d, extra=b[1].type if b[1].type != BPCHAR else TEXT)
                if s2 is not None:
                    return '(%s, %s) %s (%s)' % (sql, b[0], self.ch(['IN', 'NOT IN']), s2.sql)
        return '%s %s (%s)' % (sql, self.ch(['IN', 'IN', 'NOT IN']), s.sql)

    def subselect_typed(self, ctx, mode, t, col, d, extra=None):
        """A one-column sub-query whose column is preferably of col's domain."""
        self.want_domain = col.domain
        try:
            types = [t] if extra is None else [t, extra]
            return self.subselect(ctx, mode, types, d)
        finally:
            self.want_domain = None

    def p_any_sub(self, ctx, d):
        t = self.ch([INT4, NUM, TSTZ, TEXT])
        s = self.subselect(ctx, 'in', [t], d)
        if s is None:
            return None
        return '%s %s %s (%s)' % (self.expr(ctx, t, d + 1), self.ch(['=', '<', '>=', '<>']), self.ch(['ANY', 'ALL', 'SOME']), s.sql)

    # -- aggregates -------------------------------------------------------------

    def agg_filter(self, ictx):
        if self.pr(0.15):
            return ' FILTER (WHERE %s)' % self.bool_expr(ictx, 1)
        return ''

    def aggregate(self, ctx, t, d):
        """An aggregate call of result type t, in a grouped ctx."""
        if not ctx.agg_ok:
            return None
        ictx = ctx.inside_agg()
        ie = lambda tt: self.expr(ictx, tt, max(d, 1) + 1)
        f = self.agg_filter
        opts = []
        if t in (INT8,):
            opts += [
                (4, lambda: 'count(*)%s' % f(ictx)),
                (3, lambda: 'count(%s)%s' % (ie(self.wch(OUT_TYPES)), f(ictx))),
                (2, lambda: 'count(DISTINCT %s)%s' % (ie(self.wch(OUT_TYPES)), f(ictx))),
                (2, lambda: 'sum(%s)%s' % (ie(INT4), f(ictx))),
                (1, lambda: 'regr_count(%s, %s)' % (ie(FLOAT8), ie(FLOAT8))),
                (1, lambda: '%s(%s) WITHIN GROUP (ORDER BY %s)' % (self.ch(['rank', 'dense_rank']), self.const(INT4), ie(INT4))),
            ]
        if t == INT4:
            opts += [
                (2, lambda: '%s(%s)%s' % (self.ch(['min', 'max']), ie(INT4), f(ictx))),
                (1, lambda: '%s(%s)' % (self.ch(['bit_and', 'bit_or', 'bit_xor']), ie(INT4))),
                (1, lambda: 'count(*)::int'),
            ]
        if t in (NUM,):
            opts += [
                (3, lambda: 'sum(%s)%s' % (ie(self.ch([NUM, INT8])), f(ictx))),
                (3, lambda: 'avg(%s)%s' % (ie(self.ch([NUM, INT4])), f(ictx))),
                (1, lambda: 'sum(DISTINCT %s)' % ie(NUM)),
                (1, lambda: 'avg(DISTINCT %s)' % ie(INT4)),
                (2, lambda: 'round(avg(%s), %d)' % (ie(NUM), self.rint(0, 4))),
                (1, lambda: '%s(%s)' % (self.ch(['stddev', 'stddev_pop', 'stddev_samp', 'variance', 'var_pop', 'var_samp']), ie(self.ch([NUM, INT4])))),
            ]
        if t == FLOAT8:
            opts += [
                (2, lambda: 'avg(%s)' % ie(FLOAT8)),
                (2, lambda: '%s(%s, %s)' % (self.ch(['corr', 'covar_pop', 'covar_samp', 'regr_slope', 'regr_intercept', 'regr_r2', 'regr_avgx', 'regr_avgy', 'regr_sxx', 'regr_syy', 'regr_sxy']), ie(FLOAT8), ie(FLOAT8))),
                (2, lambda: 'percentile_cont(%s) WITHIN GROUP (ORDER BY %s%s)' % (self.lit(self.ch(['0.5', '0.25', '0.9', '0', '1']), '0.5', FLOAT8), ie(FLOAT8), self.ch(['', ' DESC']))),
                (1, lambda: '%s(%s) WITHIN GROUP (ORDER BY %s)' % (self.ch(['percent_rank', 'cume_dist']), self.const(INT4), ie(INT4))),
                (1, lambda: '%s(%s::float8)' % (self.ch(['stddev', 'variance', 'sum']), ie(FLOAT4))),
            ]
        if t == FLOAT4:
            opts += [(1, lambda: 'sum(%s)' % ie(FLOAT4)), (1, lambda: 'max(%s)' % ie(FLOAT4))]
        if t == INTERVAL:
            opts += [
                (2, lambda: '%s(%s)' % (self.ch(['sum', 'avg', 'min', 'max']), ie(INTERVAL))),
                (1, lambda: 'percentile_cont(%s) WITHIN GROUP (ORDER BY %s)' % (self.ch(['0.5', '0.1']), ie(INTERVAL))),
            ]
        if t == BOOL:
            opts += [(3, lambda: '%s(%s)%s' % (self.ch(['bool_and', 'bool_or', 'every']), self.bool_expr(ictx, 1), f(ictx)))]
        if t == TEXT:
            def sagg():
                x = ie(TEXT)
                sep = self.text_lit(self.ch([',', ' ', '|', '']))
                if self.pr(0.3):
                    return 'string_agg(DISTINCT %s, %s ORDER BY %s%s)%s' % (x, sep, x, self.ch(['', ' DESC']), f(ictx))
                return 'string_agg(%s, %s ORDER BY %s)%s' % (x, sep, self.agg_order(ictx, x), f(ictx))
            opts += [(3, lambda: self.digest_text(sagg())),
                     (1, lambda: 'mode() WITHIN GROUP (ORDER BY %s)' % ie(TEXT)),
                     (1, lambda: 'percentile_disc(%s) WITHIN GROUP (ORDER BY %s)' % (self.ch(['0.5', '0.2']), ie(TEXT))),
                     (1, lambda: 'md5(%s)' % sagg())]
        if t == JSONB:
            def jagg():
                x = ie(self.ch([INT4, TEXT, NUM, JSONB, STATUS]))
                if self.pr(0.3):
                    return "jsonb_object_agg(COALESCE(%s, 'null'), %s ORDER BY %s)" % (ie(TEXT), x, x)
                return 'jsonb_agg(%s ORDER BY %s)%s' % (x, self.agg_order(ictx, x), f(ictx))
            opts += [(3, lambda: self.digest_json(jagg()))]
        if t in (TEXTARR, INTARR):
            et = TEXT if t == TEXTARR else INT4

            def aagg():
                x = ie(et)
                if et == TEXT:
                    x = '(%s)::text' % x
                if self.pr(0.3):
                    return 'array_agg(DISTINCT %s ORDER BY %s)' % (x, x)
                return 'array_agg(%s ORDER BY %s)%s' % (x, self.agg_order(ictx, x), f(ictx))
            opts += [(3, lambda: '(%s)[1:%d]' % (aagg(), self.rint(1, 5)))]
        if t in MINMAX_TYPES and t not in (INT4, FLOAT4, TEXTARR, INTARR):
            opts += [(2, lambda: '%s(%s)%s' % (self.ch(['min', 'max']), ie(t), f(ictx)))]
        if t in (TSTZ, DATE, STATUS, NUM, INT8, INT4):
            opts += [(1, lambda: 'percentile_disc(%s) WITHIN GROUP (ORDER BY %s)' % (self.ch(['0.5', '0.75', '0']), ie(t))),
                     (1, lambda: 'mode() WITHIN GROUP (ORDER BY %s%s)' % (ie(t), self.ch(['', ' DESC']))),
                     (1, lambda: 'any_value(%s)' % ie(t) if self.pr(0.3) else 'min(%s)' % ie(t))]
        if not opts:
            return None
        got = self.wch(opts)()
        if self.mistake == 'nested_agg' and not getattr(self, 'mistake_done', False):
            self.mistake_done = True
            return 'sum(count(*))'
        return got

    def agg_order(self, ictx, x):
        """ORDER BY inside an aggregate: the argument itself last, so that the
        result does not depend on the input order."""
        if self.pr(0.4):
            return '%s%s, %s' % (self.expr(ictx, self.ch([INT4, TSTZ, TEXT]), 2), self.ch(['', ' DESC', ' NULLS FIRST']), x)
        return '%s%s' % (x, self.ch(['', ' DESC', ' NULLS FIRST', ' DESC NULLS LAST']))

    def digest_text(self, sql):
        """Long aggregates are shortened so that results stay small."""
        k = self.r.randrange(4)
        if k == 0:
            return 'md5(%s)' % sql
        if k == 1:
            return 'left(%s, %d)' % (sql, self.rint(10, 60))
        if k == 2:
            return 'length(%s)::text' % sql
        return 'left(%s, 120)' % sql

    def digest_json(self, sql):
        k = self.r.randrange(3)
        if k == 0:
            return "jsonb_path_query_array(%s, '$[0 to 2]')" % sql
        if k == 1:
            return 'to_jsonb(md5(%s::text))' % sql
        return 'to_jsonb(jsonb_array_length(CASE jsonb_typeof(x.j) WHEN \'array\' THEN x.j ELSE \'[]\' END))'.replace('x.j', sql)

    # -- window functions --------------------------------------------------------

    def window(self, ctx, t, d):
        if not ctx.win_ok:
            return None
        pctx = ctx.plain()
        pe = lambda tt: self.expr(pctx, tt, max(d, 2) + 1)
        opts = []
        if t == INT8:
            opts += [(4, lambda: ('%s()' % self.ch(['row_number', 'rank', 'dense_rank']), True, False)),
                     (2, lambda: ('count(*)', False, True)),
                     (1, lambda: ('count(%s)' % pe(self.wch(OUT_TYPES)), False, True)),
                     (1, lambda: ('sum(%s)' % pe(INT4), False, True))]
        if t == INT4:
            opts += [(2, lambda: ('ntile(%d)' % self.rint(1, 5), True, False))]
        if t == FLOAT8:
            opts += [(2, lambda: ('%s()' % self.ch(['percent_rank', 'cume_dist']), True, False)),
                     (1, lambda: ('avg(%s)' % pe(FLOAT8), False, True))]
        if t == NUM:
            opts += [(2, lambda: ('%s(%s)' % (self.ch(['sum', 'avg']), pe(NUM)), False, True))]
        if t == INTERVAL:
            opts += [(1, lambda: ('%s(%s)' % (self.ch(['sum', 'max']), pe(INTERVAL)), False, True))]
        if t == BOOL:
            opts += [(1, lambda: ('bool_or(%s)' % self.bool_expr(pctx, 2), False, True))]
        if t == TEXT:
            opts += [(1, lambda: ("string_agg(%s, ',')" % pe(TEXT), False, 'small'))]
        if t in MINMAX_TYPES:
            opts += [(1, lambda: ('%s(%s)' % (self.ch(['min', 'max']), pe(t)), False, True))]
        if t not in (BOOL,):
            opts += [
                (3, lambda: self.lag_lead(pctx, t, d)),
                (2, lambda: ('%s(%s)' % (self.ch(['first_value', 'last_value']), pe(t)), False, True)),
                (1, lambda: ('nth_value(%s, %d)' % (pe(t), self.rint(1, 3)), False, True)),
            ]
        if not opts:
            return None
        fn, needs_order, framed = self.wch(opts)()
        return '%s OVER %s' % (fn, self.over(ctx, needs_order, framed))

    def lag_lead(self, pctx, t, d):
        x = self.expr(pctx, t, 3)
        k = self.r.randrange(3)
        if k == 0:
            return ('%s(%s)' % (self.ch(['lag', 'lead']), x), True, False)
        if k == 1:
            return ('%s(%s, %d)' % (self.ch(['lag', 'lead']), x, self.rint(0, 3)), True, False)
        return ('%s(%s, %d, %s)' % (self.ch(['lag', 'lead']), x, self.rint(1, 2), self.expr(pctx, t, 3)), True, False)

    def over(self, ctx, needs_order, framed):
        lv = ctx.lv
        pctx = ctx.plain()
        # a named window from the WINDOW clause
        if lv is not None and getattr(lv, 'windows', None) and framed != 'small' and self.pr(0.4):
            name, has_order = self.ch(lv.windows)
            if has_order or not needs_order:
                if framed is True and has_order and self.pr(0.5):
                    return '(%s %s)' % (name, self.frame(ctx, None, framed))
                return name
            return '(%s ORDER BY %s)' % (name, self.win_order_list(pctx)[0])
        parts = []
        nd_part = 1
        if self.pr(0.6):
            ps = []
            for _ in range(self.rint(1, 2)):
                c = self.col_of(pctx, [INT4, INT8, TEXT, BPCHAR, STATUS, BOOL, DATE])
                if c is not None and self.pr(0.8):
                    ps.append(c[0])
                    nd_part = max(nd_part, min(c[1].nd if c[1] is not None else 10, 1000))
                else:
                    ps.append(self.expr(pctx, self.ch([INT4, TEXT, BOOL]), 3))
                    nd_part = max(nd_part, 3)
            parts.append('PARTITION BY ' + ', '.join(ps))
        okey = None
        ordered = False
        if needs_order or self.pr(0.7):
            keys, okey = self.win_order_list(pctx)
            parts.append('ORDER BY ' + keys)
            ordered = True
        if framed == 'small':
            parts.append('ROWS BETWEEN %d PRECEDING AND CURRENT ROW' % self.rint(1, 2))
        elif framed and ordered and self.pr(0.7):
            size = max(1, ctx.est // nd_part)
            parts.append(self.frame(ctx, okey, framed, size))
        return '(%s)' % ' '.join(parts)

    def win_order_list(self, pctx):
        """An ORDER BY for a window, and its single key's type if it has one."""
        n = self.wch([(3, 1), (2, 2), (1, 3)])
        keys = []
        single = None
        for i in range(n):
            c = self.col_of(pctx, [INT4, INT8, NUM, TSTZ, TEXT, STATUS, DATE])
            if c is not None and self.pr(0.85):
                sql, t = c[0], c[1].type if c[1] is not None else None
            else:
                t = self.ch([INT4, NUM, TSTZ, TEXT])
                sql = self.expr(pctx, t, 3)
            keys.append(sql + self.ch(['', '', ' DESC', ' NULLS FIRST', ' DESC NULLS LAST']))
            if n == 1:
                single = (sql, t)
        return ', '.join(keys), single

    def frame(self, ctx, okey, framed, size=100000):
        mode = self.wch([(4, 'ROWS'), (2, 'RANGE'), (2, 'GROUPS')])
        offset_ok = mode != 'RANGE' or (okey is not None and okey[1] in (INT4, INT8, NUM, TSTZ, DATE))
        bounds = [(0, 'UNBOUNDED PRECEDING'), (2, 'CURRENT ROW'), (4, 'UNBOUNDED FOLLOWING')]
        if offset_ok:
            if mode == 'RANGE' and okey[1] in (TSTZ, DATE):
                off = lambda: "interval '%s'" % self.ch(['1 day', '7 days', '12 hours'])
            elif mode == 'RANGE' and okey[1] == NUM:
                off = lambda: self.ch(['1', '10.5', '100'])
            else:
                off = lambda: str(self.rint(0, 3))
            bounds += [(1, None), (3, None)]
        else:
            off = None
        while True:
            a = self.ch(bounds)
            b = self.ch(bounds)
            if a[0] <= b[0] and a[0] != 4 and b[0] != 0:
                break
        cheap = a[0] == 0 or (a[0] in (1, 2, 3) and b[0] in (1, 2, 3) and mode == 'ROWS')
        excl = ''
        if self.pr(0.2):
            excl = ' EXCLUDE ' + self.ch(['CURRENT ROW', 'GROUP', 'TIES', 'NO OTHERS'])
            cheap = cheap and excl == ' EXCLUDE NO OTHERS'
        if (not cheap and size > 400) or (framed == 'small' and not (mode == 'ROWS' and a[0] in (1, 2) and b[0] in (2, 3))):
            if framed == 'small':
                return 'ROWS BETWEEN %s PRECEDING AND CURRENT ROW' % self.rint(1, 2)
            return '%s BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW' % mode
        def show(bd):
            if bd[1] is not None:
                return bd[1]
            return '%s %s' % (off(), 'PRECEDING' if bd[0] == 1 else 'FOLLOWING')
        if b[0] == 2 and self.pr(0.3) and a[0] != 3:
            return '%s %s%s' % (mode, show(a), excl)
        return '%s BETWEEN %s AND %s%s' % (mode, show(a), show(b), excl)

    # -- FROM ------------------------------------------------------------------

    def base_rel(self, table, renames=None):
        rows, prefix, cols = TABLES[table]
        alias = self.alias(prefix)
        cs = []
        for i, c in enumerate(cols):
            if renames and i < len(renames):
                cs.append(c.renamed(renames[i]))
            else:
                cs.append(c)
        return Rel(alias, cs, rows, table)

    def restrictor(self, rel):
        """A condition that makes a base table small, and the rows left."""
        a = rel.alias
        t = rel.table
        orig = [c.name for c in TABLES[t][2]]
        cur = [c.name for c in rel.cols]
        col = lambda n: '%s.%s' % (a, cur[orig.index(n)])
        k = self.r.randrange(3)
        if t == 'customers':
            if k == 0:
                n = self.rint(3, 60)
                return ('%s <= %s' % (col('id'), self.int_lit(n, True)), n)
            if k == 1:
                return ('%s = %s' % (col('country'), self.text_lit(self.ch(COUNTRIES))), 62)
            lo = self.rint(1, 450)
            return ('%s BETWEEN %s AND %s' % (col('id'), self.int_lit(lo), self.int_lit(lo + 30)), 31)
        if t == 'orders':
            if k == 0:
                return ('%s = %s' % (col('customer_id'), self.int_lit(self.rint(1, 500), True)), 8)
            if k == 1:
                lo = self.rint(1, 3900)
                n = self.rint(3, 80)
                return ('%s BETWEEN %s AND %s' % (col('id'), self.int_lit(lo), self.int_lit(lo + n)), n + 1)
            m = self.rint(1, 12)
            dd = self.rint(1, 5)
            start = '2025-%02d-%02d 00:00:00+00' % (m, self.rint(1, 27))
            return ('%s >= %s AND %s < %s + interval \'%d days\'' % (col('placed_at'), self.ts_lit(start, True), col('placed_at'), self.ts_lit(start), dd), 11 * dd)
        if t == 'order_items':
            if k == 0:
                return ('%s = %s' % (col('product_id'), self.int_lit(self.rint(1, 200), True)), 50)
            lo = self.rint(1, 3950)
            n = self.rint(2, 40)
            return ('%s BETWEEN %s AND %s' % (col('order_id'), self.int_lit(lo), self.int_lit(lo + n)), int(2.5 * (n + 1)))
        if t == 'products':
            if k == 0:
                return ('%s = %s' % (col('category_id'), self.int_lit(self.rint(5, 12), True)), 25)
            lo = self.rint(1, 180)
            return ('%s BETWEEN %s AND %s' % (col('id'), self.int_lit(lo), self.int_lit(lo + 20)), 21)
        if t == 'inventory':
            n = self.rint(5, 60)
            return ('%s < %s' % (col('product_id'), self.int_lit(n, True)), n)
        return None

    def values_rel(self):
        alias = self.alias('vv')
        n = self.rint(1, 3)
        kinds = []
        for _ in range(n):
            kinds.append(self.ch(['customer', 'product', 'category', 'status', 'country', 'num', 'text', 'ts']))
        rows = self.rint(1, 5)
        cols = []
        names = []
        for i, k in enumerate(kinds):
            name = 'v%d' % (i + 1)
            names.append(name)
            if k in ('customer', 'product', 'category'):
                src = {'customer': TABLES['customers'][2][0], 'product': TABLES['products'][2][0], 'category': TABLES['categories'][2][0]}[k]
                cols.append(Col(name, INT4, nd=rows, domain=k, samples=src.samples))
            elif k == 'status':
                cols.append(Col(name, STATUS, nd=rows, domain='status', samples=STATUSES))
            elif k == 'country':
                cols.append(Col(name, TEXT, nd=rows, domain='country', kind='country', samples=COUNTRIES))
            elif k == 'num':
                cols.append(Col(name, NUM, nd=rows, samples=['1.5', '10', '99.99', '250.00']))
            elif k == 'text':
                cols.append(Col(name, TEXT, nd=rows, samples=['red', 'blue', 'vip', 'x', 'Customer 7']))
            else:
                cols.append(Col(name, TSTZ, nd=rows, kind='ts2025', samples=TS_2025))
        lines = []
        for r_ in range(rows):
            vals = []
            for i, c in enumerate(cols):
                if self.pr(0.08) and r_ > 0:
                    vals.append('NULL')
                    c.nullable = True
                    continue
                v = self.ch(c.samples)
                if c.type == INT4:
                    vals.append(self.int_lit(v))
                elif c.type == STATUS:
                    vals.append(self.lit("'%s'::order_status" % v, v, STATUS) if r_ == 0 else self.lit("'%s'" % v, v, STATUS, True))
                elif c.type == NUM:
                    vals.append(self.lit(v, v, NUM))
                elif c.type == TSTZ:
                    vals.append(self.ts_lit(v) if r_ == 0 else self.ts_lit(v, True))
                else:
                    vals.append(self.text_lit(v, r_ > 0) if r_ > 0 else self.text_lit(v, False) + '::text')
            lines.append('(%s)' % ', '.join(vals))
        sql = '(VALUES %s) AS %s(%s)' % (', '.join(lines), alias, ', '.join(names))
        return sql, Rel(alias, cols, rows)

    def srf_rel(self, left_rels):
        """A set-returning function in FROM; lateral when it uses left_rels."""
        alias = self.alias('fn')
        ordi = self.pr(0.3)
        lateral_src = []
        for rel in left_rels:
            for c in rel.cols:
                if c.type in (TEXTARR, JSONB) and c.kind in ('tags', 'profile', 'attrs'):
                    lateral_src.append((rel, c))
                if c.type == TEXT and c.kind in ('cname', 'email', 'note'):
                    lateral_src.append((rel, c))
        if lateral_src and self.pr(0.6):
            rel, c = self.ch(lateral_src)
            ref = rel.ref(c)
            fan = 2
            if c.kind == 'tags':
                fn, cols = 'unnest(%s)' % ref, [Col('tag', TEXT, nd=3)]
                fan = 1
            elif c.kind == 'profile':
                k = self.r.randrange(4)
                if k == 0:
                    fn, cols = 'jsonb_array_elements(%s->\'langs\')' % ref, [Col('lang', JSONB, nd=4)]
                elif k == 1:
                    fn, cols = 'jsonb_array_elements_text(%s->\'langs\')' % ref, [Col('lang', TEXT, nd=4)]
                elif k == 2:
                    fn, cols = 'jsonb_each(%s)' % ref, [Col('key', TEXT, nd=3), Col('value', JSONB, nd=50)]
                    fan = 3
                else:
                    sql = 'jsonb_to_record(%s) AS %s(age int, newsletter boolean)' % (ref, alias)
                    return sql, Rel(alias, [Col('age', INT4, True, nd=60, samples=[18, 30, 45, 77]), Col('newsletter', BOOL, True, nd=2)], 1), 1
            elif c.kind == 'attrs':
                k = self.r.randrange(3)
                if k == 0:
                    fn, cols = 'jsonb_each(%s)' % ref, [Col('key', TEXT, nd=2), Col('value', JSONB, nd=50)]
                elif k == 1:
                    fn, cols = 'jsonb_each_text(%s)' % ref, [Col('key', TEXT, nd=2), Col('value', TEXT, nd=50)]
                else:
                    fn, cols = 'jsonb_object_keys(%s)' % ref, [Col('key', TEXT, nd=2, samples=['color', 'rating'])]
            else:
                # left(): a long note would make hundreds of words
                if self.pr(0.5):
                    fn, cols = "regexp_split_to_table(left(%s, 24), '[ @.]')" % ref, [Col('word', TEXT, nd=100)]
                else:
                    fn, cols = "string_to_table(left(%s, 24), ' ')" % ref, [Col('word', TEXT, nd=100)]
                fan = 3
            if ordi:
                cols = cols + [Col('ord', INT8, nd=3, samples=[1, 2, 3])]
            sql = '%s%s AS %s(%s)' % (fn, ' WITH ORDINALITY' if ordi else '', alias, ', '.join(c.name for c in cols))
            return sql, Rel(alias, cols, fan), fan
        k = self.r.randrange(5)
        if k == 0:
            lo = self.rint(-2, 10)
            n = self.rint(0, 20)
            step = '' if self.pr(0.7) else ', %d' % self.rint(1, 3)
            fn = 'generate_series(%s, %s%s)' % (self.int_lit(lo), self.int_lit(lo + n), step)
            cols = [Col('n', INT4, nd=n + 1, domain=self.ch(['customer', 'category', 'product', None]), samples=[lo, lo + n // 2, lo + n])]
            rows = n + 1
        elif k == 1:
            m = self.rint(1, 10)
            fn = "generate_series(%s, %s, interval '%s')" % (self.ts_lit('2025-%02d-01 00:00:00+00' % m), self.ts_lit('2025-%02d-01 00:00:00+00' % (m + 2)), self.ch(['1 day', '1 week', '1 mon', '10 days']))
            cols = [Col('t', TSTZ, nd=60, kind='ts2025', samples=TS_2025)]
            rows = 60
        elif k == 2:
            vals = [self.ch(['vip', 'net30', 'wholesale', 'red', 'blue', 'x']) for _ in range(self.rint(1, 4))]
            fn = 'unnest(ARRAY[%s])' % ', '.join(self.text_lit(v, False) for v in vals)
            cols = [Col('s', TEXT, nd=len(vals), samples=vals)]
            rows = len(vals)
        elif k == 3:
            vals = [self.rint(1, 12) for _ in range(self.rint(1, 4))]
            n = len(vals)
            fn = "unnest(ARRAY[%s], ARRAY[%s])" % (', '.join(str(v) for v in vals), ', '.join("'%s'::order_status" % self.ch(STATUSES) for _ in range(self.rint(1, 4))))
            cols = [Col('a', INT4, True, nd=n, domain='category', samples=vals), Col('b', STATUS, True, nd=n, domain='status', samples=STATUSES)]
            rows = 4
        else:
            fn = "jsonb_array_elements(%s)" % self.lit("'[{\"k\": 1, \"v\": \"a\"}, {\"k\": 2, \"v\": null}, {\"k\": 3}]'::jsonb", '[1,2]', JSONB)
            cols = [Col('elem', JSONB, nd=3)]
            rows = 3
        if ordi:
            cols = cols + [Col('ord', INT8, nd=rows, samples=[1, 2, 3])]
        if self.pr(0.15) and k == 0:
            sql = 'ROWS FROM (%s, generate_series(1, 3))%s AS %s(%s)' % (fn, ' WITH ORDINALITY' if ordi else '', alias, ', '.join(c.name for c in cols[:1] + [Col('m', INT4)] + cols[1:]))
            cols = cols[:1] + [Col('m', INT4, True, nd=3, samples=[1, 2, 3])] + cols[1:]
        else:
            sql = '%s%s AS %s(%s)' % (fn, ' WITH ORDINALITY' if ordi else '', alias, ', '.join(c.name for c in cols))
        return sql, Rel(alias, cols, rows), None

    def derived_rel(self, lv, lateral_from):
        """A sub-query in FROM.  lateral_from: the rels it may refer to."""
        alias = self.alias('lq' if lateral_from else 'dq')
        if lateral_from:
            outer = []
            for rel in lateral_from:
                for c in rel.cols:
                    outer.append((rel.ref(c), c))
            outer += lv.outer
            loops = lv.loops * lv.est
            s = self.select(outer, loops, 'lateral', None, lv.depth + 1, lv.ctes, corr=True)
            if s is None or loops * (SUBPLAN_COST + s.work) > MAX_WORK:
                return None
        else:
            s = self.select(lv.outer, lv.loops, 'derived', None, lv.depth + 1, lv.ctes, corr=bool(lv.outer) and self.pr(0.3))
            if s is None:
                return None
        cols = s.cols
        sql = '%s(%s) AS %s' % ('LATERAL ' if lateral_from else '', s.sql, alias)
        rel = Rel(alias, cols, s.est)
        return sql, rel, s

    def cte_rel(self, lv):
        if not lv.ctes:
            return None
        name, cols, rows = self.ch(lv.ctes)
        alias = self.alias('ct')
        return '%s AS %s' % (name, alias), Rel(alias, cols, rows)

    def join_cands(self, left_rels, rel):
        """Equality join conditions between left_rels and rel: (sql, nd)."""
        out = []
        for lr in left_rels:
            for lc in lr.cols:
                if lc.domain is None:
                    continue
                for rc in rel.cols:
                    if rc.domain == lc.domain and (rc.type in COMPAT[lc.type] or lc.type in COMPAT[rc.type] or {lc.type, rc.type} <= {TEXT, BPCHAR}):
                        nd = max(min(lc.nd, lr.rows), min(rc.nd, rel.rows), 1)
                        out.append(('%s = %s' % (lr.ref(lc), rel.ref(rc)), nd, lr, lc, rc))
        return out

    def add_item(self, lv, first, allow_lateral=True):
        """Choose a FROM item, join it to what is there, and update the
        estimates.  Returns False if nothing fits."""
        for attempt in range(8):
            kind = self.wch([(14, 'table'), (2, 'derived'), (2 if not first else 0, 'lateral'),
                             (1, 'values'), (2, 'srf'), (3 if lv.ctes else 0, 'cte')])
            if attempt >= 5:
                kind = self.ch(['values', 'table'])
            renames = None
            restr = None
            using = None
            sub = None
            lateral = False
            if kind == 'table':
                table = self.wch(TABLE_WEIGHTS) if attempt < 5 else self.ch(['categories', 'products', 'inventory'])
                cur = lv.groups[-1] if lv.groups else None
                if cur and self.pr(0.15):
                    using = self.plan_using(cur, table)
                    if using:
                        renames = using[1]
                rel = self.base_rel(table, renames)
                sql = '%s %s' % (table, rel.alias)
                if renames:
                    sql = '%s AS %s(%s)' % (table, rel.alias, ', '.join(renames))
                restr = None
                p = {'orders': 0.45, 'order_items': 0.55, 'customers': 0.2, 'products': 0.15, 'inventory': 0.1}.get(table, 0)
                fits = first and rel.rows <= MAX_EST
                if not first:
                    for c in self.join_cands(lv.groups[-1][0], rel):
                        if lv.est * rel.rows / c[1] <= MAX_EST / 2:
                            fits = True
                    if fits:
                        # joined on a key to what is there: small already,
                        # and a second range would most likely miss the first
                        p *= 0.3
                if lv.correlated and not first:
                    p = max(p, 0.5)
                if lv.depth > 0 and p > 0:
                    # a derived table may be scanned again for every row of
                    # a nested loop around it: keep sub-queries small
                    p = max(p, 0.6)
                if self.pr(p) or (not fits and table in ('orders', 'order_items', 'customers')):
                    restr = self.restrictor(rel)
                if restr:
                    rel.rows = restr[1]
            elif kind == 'values':
                sql, rel = self.values_rel()
            elif kind == 'srf':
                sql, rel, fan = self.srf_rel(lv.groups[-1][0] if not first else [])
                if fan is not None:
                    lateral = True
            elif kind == 'cte':
                got = self.cte_rel(lv)
                if got is None:
                    continue
                sql, rel = got
            else:
                if lv.depth >= 3:
                    continue
                left = lv.groups[-1][0] if (kind == 'lateral' and lv.groups) else None
                got = self.derived_rel(lv, left)
                if got is None:
                    continue
                sql, rel, sub = got
                lateral = kind == 'lateral'
            # join it
            npreds = len(lv.preds)
            if restr:
                lv.preds.append(restr[0])
            if first:
                lv.est = rel.rows
                lv.work += rel.rows
                lv.from_parts.append(sql)
                lv.groups.append([[rel], [c.name for c in rel.cols]])
                lv.rels.append(rel)
                if sub is not None:
                    lv.work += sub.work
                return True
            if self.join(lv, sql, rel, lateral, using, sub):
                return True
            del lv.preds[npreds:]
        return False

    def plan_using(self, group, table):
        """Rename table's key so that USING / NATURAL join it to group."""
        rels, names = group
        tcols = TABLES[table][2]
        opts = []
        for lr in rels:
            for lc in lr.cols:
                if lc.domain not in INDEXED_DOMAINS or names.count(lc.name) != 1:
                    continue
                for i, tc in enumerate(tcols):
                    if tc.domain == lc.domain and tc.type in (INT4, INT8) and lc.type in (INT4, INT8):
                        opts.append((lc.name, i, lr, lc))
        if not opts:
            return None
        name, idx, lr, lc = self.ch(opts)
        renames = []
        for i in range(idx + 1):
            if i == idx:
                renames.append(name)
            else:
                renames.append('%s_%s' % (TABLES[table][1], tcols[i].name))
        # columns of the table after renaming
        newnames = renames + [c.name for c in tcols[idx + 1:]]
        if newnames.count(name) != 1:
            return None
        common = [n for n in newnames if n in names]
        natural = common == [name] and all(names.count(n) == 1 for n in common)
        return (name, renames, natural)

    def join(self, lv, sql, rel, lateral, using, sub):
        group = lv.groups[-1]
        left_rels = group[0]
        a = lv.est
        b = rel.rows
        cands = self.join_cands(left_rels, rel)
        all_cands = self.join_cands(lv.rels, rel) if len(lv.groups) > 1 else cands
        work_sub = sub.work if sub is not None else 0
        if lateral and sub is not None:
            work_sub = a * (SUBPLAN_COST + sub.work)
        if lateral:
            est = a * b
            if est > MAX_EST:
                return False
            k = self.wch([(3, 'comma'), (2, 'cross'), (2, 'join_true'), (2, 'left_true'), (1, 'join_on')])
            if k == 'comma':
                lv.from_parts.append(', ' + sql)
                lv.groups.append([[rel], [c.name for c in rel.cols]])
            else:
                if k == 'cross':
                    text = ' CROSS JOIN ' + sql
                elif k == 'join_true':
                    text = ' JOIN %s ON true' % sql
                elif k == 'left_true':
                    text = ' LEFT JOIN %s ON true' % sql
                else:
                    cond = self.join_condition(lv, left_rels + [rel], cands, rel)
                    text = ' %s %s ON %s' % (self.ch(['JOIN', 'LEFT JOIN']), sql, cond)
                lv.from_parts.append(text)
                group[0].append(rel)
                group[1] += [c.name for c in rel.cols]
            lv.rels.append(rel)
            lv.est = est
            lv.work += est + work_sub
            return True
        if using is not None and cands:
            name, _, natural = using
            # find the condition matching this name
            est = None
            for c in cands:
                if c[4].name == name and c[3].name == name:
                    est = a * b / c[1]
            if est is not None and est <= MAX_EST:
                # after a comma, a RIGHT or FULL join would keep every row of
                # its right side for every row of the groups before
                jt = self.ch(['JOIN', 'LEFT JOIN', 'RIGHT JOIN', 'FULL JOIN', 'INNER JOIN'] if len(lv.groups) == 1
                             else ['JOIN', 'LEFT JOIN', 'INNER JOIN'])
                if natural and self.pr(0.5):
                    text = ' NATURAL %s %s' % (jt, sql)
                else:
                    text = ' %s %s USING (%s)%s' % (jt, sql, name, self.ch(['', '', ' AS %s' % self.alias('j')]))
                lv.from_parts.append(text)
                group[0].append(rel)
                group[1] += [c.name for c in rel.cols if c.name != name]
                lv.rels.append(rel)
                lv.est = max(est, a if 'LEFT' in jt or 'FULL' in jt else 0, b if 'RIGHT' in jt or 'FULL' in jt else 0)
                lv.work += a + b + est
                return True
        eq = [c for c in cands if a * b / c[1] <= MAX_EST]
        small = a * b <= MAX_NONEQUI
        if not eq and not small:
            # a comma join with the condition in WHERE may reach other groups
            eq2 = [c for c in all_cands if a * b / c[1] <= MAX_EST]
            if not eq2:
                return False
            c = self.ch(eq2)
            lv.from_parts.append(', ' + sql)
            lv.groups.append([[rel], [x.name for x in rel.cols]])
            lv.preds.append(c[0])
            lv.rels.append(rel)
            est = a * b / c[1]
            lv.est = est
            lv.work += a + b + est + work_sub
            return True
        kinds = [(3, 'inner'), (2, 'left'), (2, 'comma')]
        if len(lv.groups) == 1:
            kinds += [(1, 'right'), (1, 'full')]
        if small:
            kinds += [(1, 'cross'), (1, 'nonequi')]
        k = self.wch(kinds)
        if not eq:
            k = self.ch(['cross', 'nonequi', 'comma_ne'])
        if k in ('cross', 'comma_ne'):
            est = a * b
            if k == 'cross':
                lv.from_parts.append(' CROSS JOIN ' + sql)
                group[0].append(rel)
                group[1] += [c.name for c in rel.cols]
            else:
                lv.from_parts.append(', ' + sql)
                lv.groups.append([[rel], [c.name for c in rel.cols]])
            lv.rels.append(rel)
            lv.est = est
            lv.work += est + work_sub
            return True
        if k == 'nonequi':
            ctx = Ctx(lv, left_rels + [rel], sub_ok=False, est=a * b)
            cond = self.nonequi_condition(ctx, left_rels, rel)
            jt = self.ch(['JOIN', 'LEFT JOIN', 'RIGHT JOIN'] if len(lv.groups) == 1 else ['JOIN', 'LEFT JOIN'])
            lv.from_parts.append(' %s %s ON %s' % (jt, sql, cond))
            group[0].append(rel)
            group[1] += [c.name for c in rel.cols]
            lv.rels.append(rel)
            lv.est = a * b
            lv.work += a * b + work_sub
            return True
        c = self.ch(eq)
        est = a * b / c[1]
        if k == 'comma':
            lv.from_parts.append(', ' + sql)
            lv.groups.append([[rel], [x.name for x in rel.cols]])
            lv.preds.append(c[0])
        else:
            cond = c[0]
            if self.pr(0.25) and k != 'full':
                ctx = Ctx(lv, left_rels + [rel], sub_ok=False, est=est)
                cond = '%s AND %s' % (cond, self.bool_expr(ctx, 2))
            elif k == 'full' and self.pr(0.1):
                more = [x for x in eq if x[0] != c[0]]
                if more:
                    cond = '%s AND %s' % (cond, self.ch(more)[0])
            jt = {'inner': self.ch(['JOIN', 'INNER JOIN']), 'left': self.ch(['LEFT JOIN', 'LEFT OUTER JOIN']),
                  'right': self.ch(['RIGHT JOIN', 'RIGHT OUTER JOIN']), 'full': self.ch(['FULL JOIN', 'FULL OUTER JOIN'])}[k]
            lv.from_parts.append(' %s %s ON %s' % (jt, sql, cond))
            group[0].append(rel)
            group[1] += [x.name for x in rel.cols]
            if k == 'left':
                est = max(est, a)
            elif k == 'right':
                est = max(est, b)
            elif k == 'full':
                est = max(est, a + b)
        lv.rels.append(rel)
        lv.est = est
        lv.work += a + b + est + work_sub
        return True

    def join_condition(self, lv, rels, cands, rel):
        if cands and self.pr(0.8):
            return self.ch(cands)[0]
        ctx = Ctx(lv, rels, sub_ok=False)
        return self.bool_expr(ctx, 2)

    def nonequi_condition(self, ctx, left_rels, rel):
        """A join condition without an equality on a key."""
        lctx = Ctx(ctx.lv, left_rels, sub_ok=False)
        rctx = Ctx(ctx.lv, [rel], sub_ok=False)
        for _ in range(4):
            t = self.ch([INT4, NUM, TSTZ, TEXT])
            l = self.refs(lctx, t, outer=False)
            r_ = self.refs(rctx, t, outer=False)
            if l and r_:
                a = self.ch(l)[0]
                b = self.ch(r_)[0]
                k = self.r.randrange(3)
                if k == 0:
                    return '%s %s %s' % (a, self.ch(['<', '>', '<=', '<>']), b)
                if k == 1 and t in (INT4, NUM):
                    return '%s BETWEEN %s AND %s + %s' % (b, a, a, self.int_lit(self.rint(0, 50)))
                return '(%s %s %s OR %s)' % (a, self.ch(['<', '>=']), b, self.bool_expr(ctx, 2))
        return self.bool_expr(ctx, 2)

    def build_from(self, lv, n, corr):
        """Fill lv's FROM with n items.  corr: make the first item depend on
        lv.outer through an indexed key, so that it is cheap per execution."""
        if corr and lv.outer:
            if not self.correlated_first(lv):
                return False
        elif not self.add_item(lv, True):
            return False
        for _ in range(n - 1):
            if lv.work > MAX_WORK or lv.est > (MAX_EST if lv.depth == 0 else MAX_EST / 4):
                break
            self.add_item(lv, False)
        return True

    def correlated_first(self, lv):
        """The first FROM item of a correlated sub-query, with its condition."""
        opts = []
        want = getattr(self, 'want_domain', None)
        for sql, oc in lv.outer:
            if oc is None or oc.domain is None:
                continue
            for t in TABLE_NAMES:
                rows, prefix, cols = TABLES[t]
                for c in cols:
                    if c.domain == oc.domain and (c.indexed or rows <= 200) and (c.type in COMPAT[oc.type] or oc.type in COMPAT[c.type]):
                        per = max(1, rows // max(1, c.nd))
                        # What one execution scans.  The planner plans a
                        # sub-plan for one execution: a small table is read
                        # whole, and for EXISTS, which wants one row, a
                        # sequential scan may win over the index.
                        if rows <= 200:
                            scan = rows
                        elif getattr(lv, 'mode', None) == 'exists':
                            scan = max(per, rows // 4)
                        else:
                            scan = per
                        w = 3 if want and any(x.domain == want for x in cols) else 1
                        opts.append((w, (sql, oc, t, c, per, scan)))
        if not opts:
            return False
        sql, oc, t, c, per, scan = self.wch(opts)
        if lv.loops * (SUBPLAN_COST + scan) > MAX_WORK:
            return False
        rel = self.base_rel(t)
        lv.from_parts.append('%s %s' % (t, rel.alias))
        lv.groups.append([[rel], [x.name for x in rel.cols]])
        lv.rels.append(rel)
        rel.rows = per
        lv.est = per
        lv.work += scan
        lv.correlated = True
        lv.preds.append('%s.%s = %s' % (rel.alias, c.name, sql))
        return True

    # -- SELECT -------------------------------------------------------------------

    def select(self, outer, loops, mode, want, depth, ctes, corr=False):
        """Build one SELECT (or a set operation of them).

        mode: 'top', 'derived', 'lateral', 'cte', 'scalar' (one column, at
        most one row), 'exists', 'in' (want's columns), 'array' (one column,
        any rows, ordered)."""
        if mode in ('top', 'derived', 'cte') and depth <= 2 and self.pr(0.12 if mode == 'top' else 0.08):
            return self.setop(outer, loops, mode, want, depth, ctes)
        lv = Level(outer, loops, depth, ctes)
        lv.mode = mode
        lv.windows = []
        my_ctes = []
        with_sql = ''
        if mode in ('top', 'derived', 'cte') and depth <= 1 and self.pr(0.15 if mode == 'top' else 0.05):
            with_sql, my_ctes = self.with_clause(outer, loops, depth)
            lv.ctes = list(ctes) + my_ctes
        if mode in ('top',):
            n = self.wch([(4, 1), (5, 2), (4, 3), (2, 4), (1, 5)])
        elif mode in ('derived', 'cte', 'lateral'):
            n = self.wch([(5, 1), (3, 2), (1, 3)])
        else:
            n = self.wch([(6, 1), (3, 2), (1, 3)])
        if not self.build_from(lv, n, corr):
            if corr:
                return None
            return None
        base = Ctx(lv, lv.rels, est=lv.est)
        # WHERE
        conds = list(lv.preds)
        if self.pr(0.6 if mode != 'exists' else 0.5):
            conds.append(self.bool_expr(base, 0))
        if mode == 'top' and self.mistake in ('type', 'column', 'alias', 'func', 'cast', 'divzero', 'ambiguous',
                                              'agg_where', 'win_where', 'overflow', 'regex', 'json', 'srf_where') \
                and not self.mistake_done:
            conds.append(self.bad_bool(base))
            self.mistake_done = True
        where = ' AND '.join(c if len(conds) == 1 or not (' OR ' in c and not c.startswith('(')) else '(%s)' % c for c in conds)
        # shape
        grouped = None
        group_sql = ''
        having = ''
        est = lv.est
        fd = []
        single = False
        p_group = {'top': 0.4, 'derived': 0.35, 'cte': 0.35, 'lateral': 0.3, 'scalar': 0.0, 'exists': 0.15, 'in': 0.2, 'array': 0.15}[mode]
        if mode == 'scalar':
            single_kind = self.wch([(5, 'agg'), (3, 'limit'), (1, 'key')])
            if single_kind == 'agg':
                grouped = []
                single = True
        elif self.pr(p_group):
            grouped, group_sql, est, fd = self.group_by(lv, base, mode)
            if not grouped and not group_sql:
                single = True
        ctx = Ctx(lv, lv.rels, grouped, fd, agg_ok=grouped is not None, win_ok=mode in ('top', 'derived', 'cte', 'lateral') and self.pr(0.35),
                  sub_ok=True, est=est)
        # A derived table is often pulled up into the query around it, and
        # then its select list is computed per row of that query's joins:
        # no correlated sub-queries there, where their cost is unknown.
        ctx.corr_ok = mode not in ('derived', 'cte', 'lateral')
        if grouped is not None and self.pr(0.3 if mode != 'scalar' else 0.1):
            having = self.bool_expr(ctx.plain(), 1)
            if ctx.agg_ok and self.pr(0.6):
                having = '%s %s %s' % (self.aggregate(ctx, INT8, 1) or 'count(*)', self.ch(['>', '>=', '<']), self.int_lit(self.ch([1, 2, 3, 5, 10])))
        if ctx.win_ok and self.pr(0.3):
            name = self.alias('w')
            pctx = ctx.plain()
            parts = []
            c = self.col_of(pctx, [INT4, TEXT, BPCHAR, STATUS, BOOL])
            if c is not None:
                parts.append('PARTITION BY %s' % c[0])
            has_order = self.pr(0.6)
            if has_order:
                parts.append('ORDER BY %s' % self.win_order_list(pctx)[0])
            lv.windows.append((name, has_order))
            lv.window_sql = ' WINDOW %s AS (%s)' % (name, ' '.join(parts))
        else:
            lv.window_sql = ''
        # select list
        if want is not None:
            types = list(want)
        elif mode == 'exists':
            types = []
        else:
            nmax = 6 if mode == 'top' else 4
            types = [self.wch(OUT_TYPES) for _ in range(self.wch([(3, 1), (4, 2), (3, 3), (2, 4), (1, nmax)]))]
        items = []
        out_cols = []
        if grouped and want is None and mode not in ('exists',) and self.pr(0.8):
            # the keys first, as a report would
            for k in grouped[:self.rint(1, len(grouped))]:
                items.append(k.sql)
                kc = k.col.renamed('x') if k.col is not None else Col('x', k.type, True, nd=k.nd)
                out_cols.append(kc)
            types = [k.type for k in grouped[:len(items)]] + types
        for t in types[len(items):]:
            x = None
            col = None
            if grouped is None and mode in ('top', 'derived', 'cte') and self.pr(0.06) and not items:
                x = self.target_srf(ctx, t)
                if x is not None:
                    est *= 3
            if x is None and mode == 'in' and self.want_domain:
                wd = self.want_domain
                c = self.col_of(ctx, [t], lambda c: c.domain == wd)
                if c is not None:
                    x, col = c[0], c[1].renamed('x', min(c[1].nd, est))
            if x is None and want is None and self.pr(0.45):
                c = self.col_of(ctx, [t])
                if c is not None and c[1] is not None:
                    x, col = c[0], c[1].renamed('x', min(c[1].nd, est))
            if x is None and grouped == [] and not items:
                # without GROUP BY, an aggregate makes it one row
                x = self.aggregate(ctx, t, 0)
            if x is None:
                x = self.expr(ctx, t, 0)
            if col is None:
                col = Col('x', t, True, nd=max(1, min(est, 50)))
            items.append(x)
            out_cols.append(col)
        if mode == 'top' and self.mistake == 'ungrouped' and grouped is not None and not self.mistake_done:
            c = self.col_of(Ctx(lv, lv.rels), [INT4, TEXT, TSTZ])
            if c is not None and all(k.sql != c[0] for k in grouped) and not fd:
                items.append(c[0])
                types.append(c[1].type)
                out_cols.append(c[1].renamed('x'))
                self.mistake_done = True
        names = ['x%d' % (i + 1) for i in range(len(items))]
        for i, c in enumerate(out_cols):
            c.name = names[i]
        if mode == 'exists':
            sel_list = self.ch(['1', '*', 'NULL', '%s.%s' % (lv.rels[0].alias, lv.rels[0].cols[0].name)])
            if grouped is not None:
                sel_list = '1'
        elif mode in ('scalar', 'in', 'array'):
            sel_list = ', '.join(items)
        else:
            sel_list = ', '.join('%s AS %s' % (x, n) for x, n in zip(items, names))
        # DISTINCT
        distinct = ''
        distinct_on = 0
        if mode in ('top', 'derived', 'cte', 'lateral', 'in', 'array') and items and self.pr(0.12):
            if mode in ('top', 'derived', 'cte', 'lateral') and self.pr(0.4) and len(items) >= 2:
                distinct_on = self.rint(1, min(2, len(items) - 1))
                distinct = 'DISTINCT ON (%s) ' % ', '.join(str(i + 1) for i in range(distinct_on))
            else:
                distinct = 'DISTINCT '
        # ORDER BY / LIMIT
        order = []
        limit = ''
        total = False
        if mode == 'scalar' and not single:
            order = ['1' + self.ch(['', ' DESC', ' NULLS FIRST'])]
            limit = ' LIMIT 1'
            total = True
        need_total = False
        use_limit = False
        if distinct_on:
            need_total = True
        if mode == 'array':
            need_total = True
            use_limit = True
        if mode in ('top',) and getattr(self, 'top_order', False):
            need_total = True
        if mode in ('derived', 'cte', 'lateral') and self.pr(0.25):
            use_limit = True
            need_total = True
        if mode == 'in' and self.pr(0.1):
            use_limit = True
            need_total = True
        if mode == 'top' and getattr(self, 'top_limit', False):
            use_limit = True
            need_total = True
        if need_total and items and mode != 'scalar':
            pre = []
            if distinct_on:
                pre = [str(i + 1) + self.ch(['', ' DESC']) for i in range(distinct_on)]
            extra = self.order_extras(ctx, items, distinct and not distinct_on, grouped is not None)
            order = pre + extra
            for i in range(len(items)):
                order.append(str(i + 1) + ('' if self.pr(0.7) else self.ch([' DESC', ' NULLS FIRST', ' DESC NULLS LAST'])))
            total = True
        if use_limit and items:
            limit = self.limit_clause(mode, est)
            if 'WITH TIES' not in limit:
                # with ties, every row may tie with the last one
                est = min(est, self.last_limit)
        elif mode == 'top' and getattr(self, 'top_ties', False) and items and not distinct_on and est <= WRAP_ABOVE:
            # A partial order with WITH TIES: which rows come back does not
            # depend on how ties are broken, their order does (unordered).
            order = self.order_extras(ctx, items, distinct, grouped is not None) or ['1']
            n = self.ch([1, 2, 3, 5, 10])
            limit = '\nFETCH FIRST %d ROW%s WITH TIES' % (n, 'S' if n > 1 else '')
            self.ties_used = True
        if mode == 'top' and self.mistake == 'order_pos' and not self.mistake_done:
            order = order + ['%d' % (len(items) + self.rint(1, 3))]
            self.mistake_done = True
        if mode == 'top' and self.mistake == 'limit' and not self.mistake_done:
            limit = ' LIMIT %s' % self.ch(['-1', "'x'", '1.5::numeric(3,1) - 3'])
            self.mistake_done = True
        sql = '%sSELECT %s%s\nFROM %s' % (with_sql, distinct, sel_list, ''.join(lv.from_parts))
        if where:
            sql += '\nWHERE %s' % where
        if group_sql:
            sql += '\n' + group_sql
        if having:
            sql += '\nHAVING %s' % having
        if lv.window_sql and ' OVER ' in sql:
            sql += lv.window_sql
        elif lv.window_sql and ' OVER ' not in sql and self.pr(0.2):
            sql += lv.window_sql
        if order:
            sql += '\nORDER BY ' + ', '.join(order)
        sql += limit
        if mode in ('scalar',) and not single:
            est = 1
        if single:
            est = 1
        work = lv.work
        s = Sel(sql, types, names, out_cols, est, single and not having and ' OVER ' not in sql, total, work)
        s.has_srf = '\x03' in sql
        s.sql = s.sql.replace('\x03', '')
        return s

    def target_srf(self, ctx, t):
        if t == INT4:
            return '\x03generate_series(1, %d)' % self.rint(1, 3)
        if t == TEXT:
            c = self.col_of(ctx, [TEXTARR])
            if c is not None:
                return '\x03unnest(%s)' % c[0]
            return "\x03unnest(ARRAY['a', 'b'])"
        if t == JSONB:
            c = self.col_of(ctx, [JSONB])
            if c is not None and c[1] is not None and c[1].kind == 'profile':
                return "\x03jsonb_array_elements(%s->'langs')" % c[0]
        return None

    def order_extras(self, ctx, items, distinct_plain, grouped):
        """Leading ORDER BY keys before the total order of every column."""
        out = []
        for _ in range(self.wch([(4, 0), (3, 1), (2, 2)])):
            if distinct_plain or grouped or self.pr(0.4):
                if not items:
                    break
                i = self.rint(1, len(items))
                key = str(i)
            else:
                got = self.key_expr(ctx.plain()) if ctx.grouped is None else None
                if got is None:
                    continue
                key = got[0]
            k = self.r.randrange(6)
            if k == 0:
                key += ' DESC'
            elif k == 1:
                key += ' USING %s' % self.ch(['<', '>'])
            elif k == 2:
                key += ' NULLS FIRST'
            elif k == 3:
                key += ' DESC NULLS LAST'
            elif k == 4:
                key += ' ASC'
            out.append(key)
        return out

    def limit_clause(self, mode, est=1):
        n = self.ch([1, 2, 3, 5, 10, 20, 50, 100] if mode != 'array' else [1, 2, 3, 5, 10, 20])
        self.last_limit = n
        k = self.r.randrange(6)
        if k == 4 and est > WRAP_ABOVE:
            # WITH TIES returns every duplicate of the last row
            k = 5
        if k == 0:
            return '\nLIMIT %s' % self.int_lit(n, False)
        if k == 1:
            return '\nLIMIT %d OFFSET %d' % (n, self.rint(0, 20))
        if k == 2:
            return '\nOFFSET %d ROWS FETCH FIRST %d ROWS ONLY' % (self.rint(0, 10), n)
        if k == 3:
            return '\nFETCH %s %d %s ONLY' % (self.ch(['FIRST', 'NEXT']), n, self.ch(['ROW', 'ROWS']))
        if k == 4:
            return '\nFETCH FIRST %d ROWS WITH TIES' % n
        return '\nLIMIT %d' % n

    def group_by(self, lv, base, mode):
        """Choose GROUP BY keys.  Returns (keys, clause, est rows, fd rels)."""
        if self.pr(0.15):
            return [], '', 1, []
        keys = []
        nkeys = self.wch([(4, 1), (3, 2), (1, 3)])
        fd = []
        for _ in range(nkeys):
            k = self.r.randrange(10)
            if k < 6:
                c = self.col_of(Ctx(lv, lv.rels), [INT4, INT8, TEXT, BPCHAR, STATUS, BOOL, NUM, TSTZ, TEXTARR, DATE],
                                lambda c: c.nd <= 500 or self.pr(0.2), outer=False)
                if c is None or c[1] is None:
                    continue
                if any(x.sql == c[0] for x in keys):
                    continue
                keys.append(Key(c[0], c[1].type, c[1], c[1].nd))
            elif k < 9:
                got = self.key_expr(Ctx(lv, lv.rels, sub_ok=False))
                if got is None or any(x.sql == got[0] for x in keys):
                    continue
                keys.append(Key(got[0], got[1], None, got[2]))
            else:
                # group by a primary key: the table's other columns may be used
                tables = [r for r in lv.rels if r.table]
                if not tables:
                    continue
                rel = self.ch(tables)
                pk = rel.cols[0]
                if rel.table == 'order_items':
                    continue
                if any(x.sql == rel.ref(pk) for x in keys):
                    continue
                keys.append(Key(rel.ref(pk), pk.type, pk, pk.nd))
                fd.append(rel)
        if not keys:
            return [], '', 1, []
        est = 1
        for k in keys:
            est *= max(1, k.nd)
        est = min(est, lv.est)
        kind = self.wch([(10, 'plain'), (2, 'rollup'), (1, 'cube'), (2, 'sets')])
        if fd:
            kind = 'plain'
        rend = []
        for i, k in enumerate(keys):
            rend.append(k.sql)
        if kind == 'plain':
            clause = 'GROUP BY ' + ', '.join(rend)
        elif kind == 'rollup':
            clause = 'GROUP BY %sROLLUP (%s)' % (self.ch(['', '', 'DISTINCT ']), ', '.join(rend))
            est = est * 2 + 1
        elif kind == 'cube':
            clause = 'GROUP BY CUBE (%s)' % ', '.join(rend[:3])
            est = est * 4 + 1
        else:
            sets = ['(%s)' % rend[0], '()']
            if len(rend) > 1:
                sets.insert(0, '(%s)' % ', '.join(rend))
                sets.append('(%s)' % rend[-1])
            clause = 'GROUP BY GROUPING SETS (%s)' % ', '.join(sets)
            est = est * 2 + 1
        if kind != 'plain':
            # NULLs appear in the keys of super-aggregate rows
            keys = [Key(k.sql, k.type, None, k.nd) if k.col is None else Key(k.sql, k.type, k.col.renamed(k.col.name), k.nd) for k in keys]
            for k in keys:
                if k.col is not None:
                    k.col.nullable = True
            keys.append(Key('grouping(%s)' % ', '.join(rend[:min(len(rend), 3)]), INT4, None, 4))
        return keys, clause, est, fd

    def key_expr(self, ctx):
        """An expression over one column, to group by: (sql, type, nd)."""
        c = self.col_of(ctx, [INT4, INT8, NUM, FLOAT4, TEXT, BPCHAR, TSTZ, STATUS, BOOL, JSONB, TEXTARR],
                        outer=False)
        if c is None:
            return None
        x, col = c
        t = col.type
        if t in (INT4, INT8):
            m = self.rint(2, 9)
            return self.ch([('(%s %% %s)' % (x, self.int_lit(m)), t, m),
                            ('(%s / %d)' % (x, self.rint(10, 500)), t, 20),
                            ('(%s > %s)' % (x, self.sample_lit(col)), BOOL, 2),
                            ('(%s)::text' % x, TEXT, col.nd)])
        if t in (TEXT, BPCHAR):
            return self.ch([('upper(%s)' % x, TEXT, col.nd), ('left(%s, %d)' % (x, self.rint(1, 9)), TEXT, 20),
                            ('length(%s)' % x, INT4, 5), ("split_part(%s, ' ', 1)" % x, TEXT, 5),
                            ('(%s LIKE %s)' % (x, self.text_lit(self.ch(TEXT_PATTERNS.get(col.kind, ['%a%'])))), BOOL, 2)])
        if t == TSTZ:
            return self.ch([("date_trunc('%s', %s)" % (self.ch(['month', 'quarter', 'week']), x), TSTZ, 12),
                            ('extract(%s from %s)' % (self.ch(['dow', 'month', 'quarter', 'hour']), x), NUM, 12),
                            ('(%s)::date' % x, DATE, 365)])
        if t == NUM:
            return self.ch([('round(%s, -2)' % x, NUM, 10), ('floor(%s / 100)' % x, NUM, 10),
                            ('(%s > %s)' % (x, self.sample_lit(col)), BOOL, 2)])
        if t == FLOAT4:
            return ('((%s)::int / 10)' % x, INT4, 5)
        if t == STATUS:
            return self.ch([('(%s)::text' % x, TEXT, 5), ("(%s IN ('paid', 'shipped'))" % x, BOOL, 2)])
        if t == BOOL:
            return ('(NOT %s)' % x, BOOL, 2)
        if t == JSONB:
            if col.kind == 'attrs':
                return ("(%s->>'color')" % x, TEXT, 4)
            return self.ch([("(%s ? 'age')" % x, BOOL, 2), ("((%s->>'age')::int / 10)" % x, INT4, 7)])
        if t == TEXTARR:
            return self.ch([('cardinality(%s)' % x, INT4, 3), ('(%s)[1]' % x, TEXT, 3)])
        return None

    def with_clause(self, outer, loops, depth):
        ctes = []
        parts = []
        recursive = False
        for i in range(self.wch([(4, 1), (2, 2)])):
            name = self.alias('cte')
            if self.pr(0.4):
                text, cols, rows = self.recursive_cte(name)
                recursive = True
            else:
                s = self.select(outer, loops, 'cte', None, depth + 1, ctes)
                if s is None:
                    continue
                mat = self.ch(['', '', 'MATERIALIZED ', 'NOT MATERIALIZED '])
                text = '%s(%s) AS %s(%s)' % (name, ', '.join(s.names), mat, s.sql)
                cols = s.cols
                rows = s.est
            parts.append(text)
            ctes.append((name, cols, rows))
        if not parts:
            return '', []
        return 'WITH %s%s\n' % ('RECURSIVE ' if recursive else '', ',\n     '.join(parts)), ctes

    def recursive_cte(self, name):
        k = self.r.randrange(5)
        if k == 0:
            # the category tree from the root down
            search = ''
            cols = [Col('id', INT4, nd=12, domain='category', samples=list(range(1, 13))),
                    Col('parent_id', INT4, True, nd=4, domain='category', samples=[1, 2, 3, 4]),
                    Col('name', TEXT, nd=12, kind='catname', samples=CATEGORY_NAMES),
                    Col('depth', INT4, nd=4, samples=[0, 1, 2, 3]),
                    Col('path', INTARR, nd=12)]
            if self.pr(0.3):
                search = ' SEARCH %s FIRST BY id SET ord' % self.ch(['DEPTH', 'BREADTH'])
                cols.append(Col('ord', TEXT if False else JSONB, nd=12))
                cols[-1].type = None
            root = self.ch(['parent_id IS NULL', 'id = %s' % self.int_lit(self.ch([1, 2, 3, 4, 7]))])
            text = ('%s(id, parent_id, name, depth, path) AS (\n'
                    '    SELECT id, parent_id, name, 0, ARRAY[id] FROM categories WHERE %s\n'
                    '    UNION ALL\n'
                    '    SELECT c.id, c.parent_id, c.name, t.depth + 1, t.path || c.id\n'
                    '    FROM categories c JOIN %s t ON c.parent_id = t.id)%s') % (name, root, name, search)
            cols = [c for c in cols if c.type is not None]
            return text, cols, 12
        if k == 1:
            n = self.rint(3, 40)
            text = ('%s(n, sq) AS (SELECT 1, 1 UNION ALL SELECT n + 1, (n + 1) * (n + 1) FROM %s WHERE n < %s)' % (name, name, self.int_lit(n)))
            return text, [Col('n', INT4, nd=n, domain=self.ch(['customer', 'category', 'product']), samples=[1, 2, n]),
                          Col('sq', INT4, nd=n, samples=[1, 4, 9])], n
        if k == 2:
            # ancestors of one category, upwards
            start = self.rint(1, 12)
            text = ('%s(id, parent_id, lvl) AS (\n'
                    '    SELECT id, parent_id, 0 FROM categories WHERE id = %s\n'
                    '    UNION ALL\n'
                    '    SELECT c.id, c.parent_id, u.lvl + 1 FROM categories c JOIN %s u ON c.id = u.parent_id)' % (name, self.int_lit(start), name))
            return text, [Col('id', INT4, nd=3, domain='category', samples=[1, 2, 7, 12]),
                          Col('parent_id', INT4, True, nd=3, domain='category', samples=[1, 2]),
                          Col('lvl', INT4, nd=3, samples=[0, 1, 2])], 3
        if k == 3:
            m = self.rint(1, 10)
            text = ("%s(d) AS (SELECT %s UNION ALL SELECT d + interval '%s' FROM %s WHERE d < %s)" % (
                name, self.ts_lit('2025-%02d-01 00:00:00+00' % m), self.ch(['1 day', '7 days', '1 mon']), name,
                self.ts_lit('2025-%02d-01 00:00:00+00' % (m + 2), True)))
            return text, [Col('d', TSTZ, nd=60, kind='ts2025', samples=TS_2025)], 60
        # UNION (not ALL): stops when no new values come
        mod = self.rint(5, 60)
        mul = self.ch([3, 7, 11, 13])
        text = ('%s(v) AS (SELECT %s UNION SELECT (v * %d) %% %d + 1 FROM %s)' % (name, self.int_lit(self.rint(1, mod)), mul, mod, name))
        return text, [Col('v', INT4, nd=mod, domain=self.ch(['customer', 'category', 'product']), samples=[1, 2, 3, mod])], mod

    def setop(self, outer, loops, mode, want, depth, ctes):
        types = want
        if types is None:
            types = [self.wch(OUT_TYPES) for _ in range(self.wch([(3, 1), (3, 2), (2, 3)]))]
        arms = []
        n = self.wch([(5, 2), (2, 3)])
        work = 0
        for i in range(n):
            s = self.select_arm(outer, loops, types, depth, i == 0)
            if s is None:
                return None
            arms.append(s)
            work += s.work
        sql = arms[0].sql_arm
        est = arms[0].est
        for s in arms[1:]:
            op = self.wch([(4, 'UNION'), (3, 'UNION ALL'), (2, 'INTERSECT'), (1, 'INTERSECT ALL'), (2, 'EXCEPT'), (1, 'EXCEPT ALL')])
            if self.pr(0.3):
                sql = '(%s)' % sql
            sql = '%s\n%s\n%s' % (sql, op, s.sql_arm)
            if op.startswith('UNION'):
                est += s.est
        if mode == 'top' and self.mistake == 'setop_cols' and not self.mistake_done:
            sql += '\nUNION\nSELECT 1, 2, 3, 4, 5, 6, 7'
            self.mistake_done = True
        names = ['x%d' % (i + 1) for i in range(len(types))]
        order = ''
        total = False
        limit = ''
        if mode == 'top' and (getattr(self, 'top_order', False) or getattr(self, 'top_limit', False)) or \
                (mode != 'top' and self.pr(0.2)):
            keys = []
            for i in range(len(types)):
                keys.append(str(i + 1) + ('' if self.pr(0.7) else self.ch([' DESC', ' NULLS FIRST'])))
            order = '\nORDER BY ' + ', '.join(keys)
            total = True
            if mode != 'top' or getattr(self, 'top_limit', False):
                limit = self.limit_clause(mode, est)
                if 'WITH TIES' not in limit:
                    est = min(est, self.last_limit)
        cols = [Col(nm, t, True, nd=max(1, min(est, 50))) for nm, t in zip(names, types)]
        s = Sel(sql + order + limit, types, names, cols, est, False, total, work)
        return s

    def select_arm(self, outer, loops, types, depth, first):
        """One branch of a set operation: a SELECT whose columns are named x1..."""
        s = self.select(outer, loops, 'derived', list(types), depth + 1, [], corr=False)
        if s is None:
            return None
        # arms with ORDER BY / LIMIT need parentheses
        if '\nORDER BY' in s.sql or '\nLIMIT' in s.sql or '\nFETCH' in s.sql or '\nOFFSET' in s.sql or s.sql.startswith('WITH'):
            s.sql_arm = '(%s)' % s.sql
        else:
            s.sql_arm = s.sql
        if not first and self.pr(0.05):
            vals = []
            for _ in range(self.rint(1, 3)):
                vals.append('(%s)' % ', '.join(self.const(t) for t in types))
            s.sql_arm = 'VALUES %s' % ', '.join(vals)
            s.est = len(vals)
        return s

    # -- mistakes --------------------------------------------------------------

    def bad_bool(self, ctx):
        k = self.mistake
        rel = self.ch(ctx.rels) if ctx.rels else None
        if k == 'type':
            return '%s > %s' % (self.expr(ctx, TEXT, 2), self.int_lit(5))
        if k == 'column' and rel is not None:
            return '%s.%s IS NULL' % (rel.alias, self.ch(['nosuch', 'idd', 'amount', 'customer']))
        if k == 'alias':
            return 'zz9.id = 1'
        if k == 'func':
            return '%s(%s) > 1' % (self.ch(['length', 'upper', 'nosuchfunc']), self.expr(ctx, INT4, 2))
        if k == 'cast':
            return "%s = %s" % (self.expr(ctx, INT4, 2), self.ch(["'abc'::int", "'12x'::int", "'2025-13-01'::date::int"]))
        if k == 'divzero':
            return '%s / %s > 1' % (self.expr(ctx, INT4, 2), self.ch(['0', '(1 - 1)', '0.0']))
        if k == 'ambiguous':
            seen = []
            for r_ in ctx.rels:
                for c in r_.cols:
                    seen.append(c.name)
            dup = [n for n in seen if seen.count(n) > 1]
            return '%s IS NOT NULL' % (dup[0] if dup else 'id')
        if k == 'agg_where':
            return 'count(*) > 0'
        if k == 'win_where':
            return 'row_number() OVER () > 1'
        if k == 'overflow':
            return '2147483647 + abs(%s) + 1 > 0' % self.expr(ctx, INT4, 2)
        if k == 'regex':
            return "%s ~ '(unclosed'" % self.expr(ctx, TEXT, 2)
        if k == 'json':
            return "%s @> '{bad'::jsonb" % self.expr(ctx, JSONB, 2)
        if k == 'srf_where':
            return 'generate_series(1, 2) > 1'
        return 'nosuchcolumn = 1'

    # -- top level -------------------------------------------------------------

    def top(self):
        """One base query: (sql with placeholders, directives, single row?)."""
        self.mistake = self.ch(MISTAKES) if self.pr(0.08) else None
        self.mistake_done = False
        self.want_domain = None
        how = self.wch([(5, 'order'), (2, 'unordered'), (3, 'wrap')])
        self.top_order = how == 'order'
        self.top_limit = how == 'order' and self.pr(0.35)
        self.top_ties = how == 'unordered' and self.pr(0.25)
        self.ties_used = False
        for _ in range(20):
            self.mistake_done = False
            lits_before = len(self.lits)
            s = self.select([], 1, 'top', None, 0, [], corr=False)
            if s is not None and s.work <= MAX_WORK * 2:
                break
            del self.lits[lits_before:]
        else:
            s = Sel('SELECT count(*) FROM categories', [INT8], ['count'], [], 1, True, False, 12)
        sql = s.sql
        directives = []
        if s.single_row and not s.has_srf:
            return sql, directives, self.mistake is not None
        if how == 'order' and s.total and (s.est <= WRAP_ABOVE or self.top_limit):
            return sql, directives, self.mistake is not None
        if how == 'unordered' and s.est <= WRAP_ABOVE and not s.total:
            directives.append('unordered')
            return sql, directives, self.mistake is not None
        # wrapped: order does not matter, size does not either
        k = self.r.randrange(4)
        if k == 0:
            w = 'SELECT count(*), sum(hashtext(q::text)) FROM (\n%s\n) q' % sql
        elif k == 1:
            w = 'SELECT count(*), bit_xor(hashtext(q::text)) FROM (\n%s\n) q' % sql
        elif k == 2:
            w = 'SELECT count(*), sum(hashtext(q::text)), count(DISTINCT q.x1) FROM (\n%s\n) q' % sql
        else:
            w = 'SELECT count(*), sum(hashtext(q::text)::bigint * 31 + length(q::text)) FROM (\n%s\n) q' % sql
        return w, directives, self.mistake is not None

    def block(self, i):
        """The statements for base query i: the query and its variants."""
        sql, directives, mistaken = self.top()
        if self.mistake == 'syntax' and not self.mistake_done:
            sql = sql.replace('SELECT ', self.ch(['SELEC ', 'SELECT SELECT ', 'SELECT , ']), 1)
            self.mistake_done = True
        out = ['-- q%d%s' % (i, ' (with a mistake: %s)' % self.mistake if self.mistake and self.mistake_done else '')]

        def stmt(extra, text):
            lines = []
            for d in directives + extra:
                lines.append('--@ %s' % d)
            lines.append(text + ';')
            out.append('\n'.join(lines))
        plain = self.render(sql)
        stmt([], plain)
        if not mistaken:
            if self.pr(0.12):
                opts = self.ch(['COSTS OFF', 'COSTS OFF', 'COSTS OFF, VERBOSE', 'COSTS OFF, SETTINGS'])
                out.append('EXPLAIN (%s)\n%s;' % (opts, plain))
            if self.pr(0.05):
                out.append('EXPLAIN\n%s;' % plain)
            if self.pr(0.10):
                sw = self.ch(PLANNER_SWITCHES)
                out.append('SET %s;' % sw)
                if self.pr(0.3):
                    out.append('EXPLAIN (COSTS OFF)\n%s;' % plain)
                stmt([], plain)
                out.append('RESET %s;' % sw.split(' =')[0])
            if self.pr(0.08):
                stmt(['binary'], plain)
            lits = self.lits_in(sql)
            if lits and self.pr(0.09):
                n = self.ch(lits)
                bind = self.lits[n][1].replace("'", "''")
                stmt(["bind '%s'" % bind] + (['binary'] if self.pr(0.2) else []), self.render(sql, n))
        return '\n\n'.join(out)



def main():
    ap = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    ap.add_argument('--seed', type=int, required=True)
    ap.add_argument('--count', type=int, default=1500)
    args = ap.parse_args()
    g = Gen(args.seed)
    w = sys.stdout.write
    w('-- Generated by compat/behavior/gen/queries.py --seed %d --count %d.\n' % (args.seed, args.count))
    w('-- Do not edit: change the generator and regenerate (compat/behavior/gen/README.md).\n')
    w('--@ errors unchecked\n')
    w('--@ include fixtures/shop.sql\n\n')
    # A slow query becomes an error on both servers rather than a hang (and
    # is a generator bug: none may time out).  Parallel plans are still
    # chosen and shown, but run without workers: how rows are shared among
    # processes depends on timing, and with it the last digit of a float
    # sum and the order of rows that tie in every sort key.
    w("SET statement_timeout = '5s';\n")
    w("SET max_parallel_workers = 0;\n\n")
    for i in range(1, args.count + 1):
        w(g.block(i))
        w('\n\n')


if __name__ == '__main__':
    main()

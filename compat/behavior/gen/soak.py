#!/usr/bin/env python3
"""Generate a soak test for the behavior suite.

    python3 compat/behavior/gen/soak.py --seed N --steps M > compat/behavior/tests/soak/seed_N.sql

The output is a complete test (see compat/behavior/README.md): a schema, then
M operations chosen at random with weights: writes of every kind, reads of
many shapes, schema changes, transactions with savepoints, a second session,
maintenance, state snapshots and restarts.  About one operation in ten is
meant to fail; the file says "--@ errors unchecked" and does not mark them.

The generator keeps a model of the schema (tables, columns, types,
constraints, indexes, views, sequences, which keys may exist) so that most
operations are meaningful, and so that every answer depends on the sequence
of statements only.  The rules that make a test give the same answers twice
are in compat/behavior/gen/README.md and next to the code that keeps them.

Plain Python 3.9 standard library.  Deterministic: one random.Random seeded
from --seed, no hash() of strings, no set iteration, no clock.
"""

import argparse
import copy
import datetime
import hashlib
import random
import sys

# ---------------------------------------------------------------------------
# Types

FAM = {
    'int': 'int', 'smallint': 'int', 'bigint': 'int',
    'numeric': 'num', 'num122': 'num',
    'text': 'text', 'varchar': 'text',
    'bool': 'bool', 'date': 'date', 'tstz': 'tstz', 'interval': 'interval',
    'uuid': 'uuid', 'bytea': 'bytea', 'jsonb': 'jsonb',
    'intarr': 'arr', 'textarr': 'arr', 'mood': 'enum',
    'int4range': 'range', 'daterange': 'range',
}
SQLTYPE = {
    'int': 'int', 'smallint': 'smallint', 'bigint': 'bigint',
    'numeric': 'numeric', 'num122': 'numeric(12,2)', 'text': 'text',
    'bool': 'boolean', 'date': 'date', 'tstz': 'timestamptz',
    'interval': 'interval', 'uuid': 'uuid', 'bytea': 'bytea', 'jsonb': 'jsonb',
    'intarr': 'int[]', 'textarr': 'text[]', 'mood': 'mood',
    'int4range': 'int4range', 'daterange': 'daterange',
}
TYPE_WEIGHTS = [
    ('int', 6), ('bigint', 3), ('smallint', 1), ('numeric', 3), ('num122', 3),
    ('text', 7), ('varchar', 3), ('bool', 3), ('date', 3), ('tstz', 3),
    ('interval', 2), ('uuid', 2), ('bytea', 2), ('jsonb', 4), ('intarr', 2),
    ('textarr', 2), ('mood', 2), ('int4range', 1.5), ('daterange', 1),
]
BRIN_OK = {'int', 'smallint', 'bigint', 'numeric', 'num122', 'text', 'varchar',
           'date', 'tstz', 'interval', 'uuid', 'bytea', 'int4range', 'daterange'}
GIN_OK = {'jsonb', 'intarr', 'textarr'}
UNIQ_OK = {'int', 'bigint', 'numeric', 'num122', 'text', 'varchar', 'uuid',
           'date', 'tstz', 'bytea'}
CHECK_KINDS = {
    'int': ['ge'], 'smallint': ['ge'], 'bigint': ['ge'], 'numeric': ['ge'],
    'num122': ['ge'], 'text': ['maxlen', 'nonempty'], 'varchar': ['nonempty'],
    'date': ['dge'], 'jsonb': ['jcont'], 'intarr': ['card'], 'textarr': ['card'],
}
# ALTER COLUMN ... TYPE: (new type, USING template or None, injective)
TRANS = {
    'int': [('bigint', None, True), ('numeric', None, True), ('text', '{c}::text', True)],
    'smallint': [('int', None, True), ('bigint', None, True)],
    'bigint': [('numeric', None, True), ('text', '{c}::text', True)],
    'numeric': [('text', '{c}::text', True)],
    'num122': [('numeric', None, True)],
    'text': [('varchar', 'left({c}, {n})', False), ('int', 'length({c})', False),
             ('jsonb', 'to_jsonb({c})', True), ('textarr', "string_to_array({c}, ' ')", False)],
    'varchar': [('text', None, True)],
    'bool': [('int', '{c}::int', True), ('text', None, True)],
    'date': [('tstz', None, True)],
    'tstz': [('date', '{c}::date', False)],
    'interval': [('text', None, True)],
    'uuid': [('text', None, True)],
    'bytea': [('text', "encode({c}, 'hex')", True)],
    'jsonb': [('text', None, True)],
    'intarr': [('textarr', None, True)],
    'textarr': [('text', "array_to_string({c}, ',')", False)],
    'mood': [('text', None, True)],
    'int4range': [('text', None, True)],
    'daterange': [('text', None, True)],
}

WORDS = ['alpha', 'bravo', 'charlie', 'delta', 'echo', 'kiwi', 'mango', 'pear',
         'quartz', 'zulu', 'lima', 'oscar']
MULTI = ['naïve café', 'Ελληνικά', '日本語のテキスト', 'русский текст', 'emoji 😀🎉',
         'straße', 'ĉu ŝi', '한국어', 'עברית', 'टेक्स्ट', '👩‍💻 dev']
SPECIAL = ["it's", 'back\\slash', 'semi;colon', '-- dashes', '/* c */', 'say "hi"',
           'tab\there', 'two\nlines', '  pad  ', '100%_off', '{a,b}', 'NULL', '\\N',
           '$$dollar$$', 'trailing ', 'ünïcödé']
ARRSTR = ['a', 'b c', '', 'NULL', 'x,y', '{q}', 'say "hi"', 'back\\slash', 'ü', '日本']
CHARS = 'abcdefghijklmnopqrstuvwxyzABCDEFXYZ0123456789 _-.,éøλжあ漢🙂'
JKEYS = ['a', 'b', 'k', 'n', 'name', 'tags', 'nested', 'ü', 'x y', '']
JSTRS = ['x', 'hello', 'ü', 'a"b', 'back\\slash', 'line\nfeed', '日本', '', '😀']
TZS = ['+00', '+02', '-05', '+05:30', '-08', '+13', ' UTC', ' Europe/Berlin',
       ' America/New_York', ' Asia/Kolkata', '']

PART_WIDTH = 1000
BUDGET = 6000          # rows per table, far below the 30,000 where ANALYZE samples
PART_BUDGET = 2500     # rows per partitioned table, all partitions together


def q(s):
    """A SQL string literal for s."""
    if any(ch in s for ch in '\n\t\r'):
        return ("E'" + s.replace('\\', '\\\\').replace("'", "''").replace('\n', '\\n')
                .replace('\t', '\\t').replace('\r', '\\r') + "'")
    return "'" + s.replace("'", "''") + "'"


def copy_esc(s):
    """s as a field of COPY's text format."""
    return (s.replace('\\', '\\\\').replace('\t', '\\t').replace('\n', '\\n')
            .replace('\r', '\\r'))


def md5hex(s):
    return hashlib.md5(s.encode('utf-8')).hexdigest()


def as_uuid(h):
    return '%s-%s-%s-%s-%s' % (h[:8], h[8:12], h[12:16], h[16:20], h[20:32])


def jstr(s):
    out = ['"']
    for ch in s:
        if ch == '"':
            out.append('\\"')
        elif ch == '\\':
            out.append('\\\\')
        elif ch == '\n':
            out.append('\\n')
        elif ord(ch) < 32:
            out.append('\\u%04x' % ord(ch))
        else:
            out.append(ch)
    out.append('"')
    return ''.join(out)


class V:
    """A value: sql is an expression for it, raw its text form (None when it
    is only an expression, so not usable in COPY)."""

    def __init__(self, sql, raw, null=False):
        self.sql = sql
        self.raw = raw
        self.null = null

    def typed(self, col):
        return 'CAST(%s AS %s)' % (self.sql, col.sqltype())


NULLV = V('NULL', None, True)


# ---------------------------------------------------------------------------
# The model

class Col:
    def __init__(self, uid, name, t, n=None):
        self.uid = uid
        self.name = name
        self.t = t
        self.n = n                # varchar length
        self.notnull = False
        self.default = None       # SQL text of a literal default
        self.dflt_seq = None      # uid of the sequence of a nextval() default
        self.check = None         # (kind, param, constraint name)
        self.may_null = True      # whether a NULL may be stored now
        self.ident = False        # GENERATED ALWAYS AS IDENTITY
        self.gen = False          # generated column (from id only)
        self.fk = None            # (parent table uid, ON DELETE action, constraint name)
        self.long = False         # may hold a value too long for a b-tree entry

    def sqltype(self):
        if self.t == 'varchar':
            return 'varchar(%d)' % self.n
        return SQLTYPE[self.t]


class Index:
    def __init__(self, name, kind, cols, deps, unique=False, plain=True,
                 constraint=False, partial=False):
        self.name = name          # None when created by LIKE ... INCLUDING INDEXES
        self.kind = kind
        self.cols = cols          # key column uids
        self.deps = deps          # every column uid it involves
        self.unique = unique
        self.plain = plain        # only plain column references
        self.constraint = constraint
        self.partial = partial


class Table:
    def __init__(self, uid, name):
        self.uid = uid
        self.name = name
        self.cols = []
        self.keys = set()         # every id that may exist (a superset)
        self.next_id = 1
        self.indexes = []
        self.kind = 'plain'       # or 'range', 'hash' (partitioned)
        self.parts = []           # [name, lo or None, hi] for range partitions
        self.hparts = []          # names of hash partitions
        self.defpart = None
        self.pctr = 0
        self.pk_name = None
        self.clustered = None

    def col(self, name):
        for c in self.cols:
            if c.name == name:
                return c
        return None

    def idcol(self):
        return self.cols[0]


class View:
    def __init__(self, uid, name, mat):
        self.uid = uid
        self.name = name
        self.mat = mat
        self.bases = []           # table uids
        self.refs = []            # (table uid, column uid) it depends on
        self.cols = []            # (output name, table uid, column uid) for plain views
        self.simple = False       # single table, updatable
        self.uniq = None          # unique index on a materialized view
        self.populated = True
        self.agg = None           # output column names of a materialized view


class Seq:
    def __init__(self, uid, name):
        self.uid = uid
        self.name = name


class Enum:
    def __init__(self, uid, name, labels):
        self.uid = uid
        self.name = name
        self.labels = labels
        self.added = []


class Txn:
    def __init__(self, iso):
        self.iso = iso
        self.levels = [{'sp': None, 'saved': {}}]
        self.aborted = False
        self.locked = set()
        self.s2_dirty = set()
        self.n = 0
        self.spctr = 0


class Sess:
    def __init__(self, name):
        self.name = name
        self.txn = None
        self.seqs_used = set()
        self.lastval = False


class Ctx:
    def __init__(self, sess, tables, views, ddl_ok, restricted):
        self.sess = sess
        self.tables = tables
        self.views = views
        self.ddl_ok = ddl_ok
        self.restricted = restricted   # second session beside an open transaction
        self.in_txn = sess.txn is not None


class Skip(Exception):
    pass


# ---------------------------------------------------------------------------

class Gen:
    def __init__(self, seed, steps):
        self.seed = seed
        self.steps = steps
        self.r = random.Random(seed)
        self.lines = []
        self.objs = {}
        self.uidctr = 0
        self.ctr = {}
        self.uctr = 0
        self.tagctr = 0
        self.dropped_tables = []
        self.dropped_cols = []     # (table uid, name)
        self.dropped_idx = []
        self.S = {'main': Sess('main'), 's2': Sess('s2')}
        self.sess = self.S['main']
        self.nstmt = 0
        self.marks = 0
        self.enum_uid = None
        self.opno = 0
        self.last_visit = 0

    @property
    def enum(self):
        return self.objs[self.enum_uid]

    # -- randomness ---------------------------------------------------------

    def rand(self):
        return self.r.random()

    def ri(self, a, b):
        return a + int(self.r.random() * (b - a + 1))

    def chance(self, p):
        return self.r.random() < p

    def pick(self, seq):
        seq = list(seq)
        return seq[int(self.r.random() * len(seq))]

    def wpick(self, pairs):
        total = 0.0
        for _, w in pairs:
            total += w
        x = self.r.random() * total
        for item, w in pairs:
            x -= w
            if x < 0:
                return item
        return pairs[-1][0]

    def sample(self, seq, k):
        seq = list(seq)
        out = []
        while seq and len(out) < k:
            i = int(self.r.random() * len(seq))
            out.append(seq.pop(i))
        return out

    def name(self, prefix):
        n = self.ctr.get(prefix, 0) + 1
        self.ctr[prefix] = n
        return '%s%d' % (prefix, n)

    def newuid(self):
        self.uidctr += 1
        return self.uidctr

    def tag(self):
        self.tagctr += 1
        return 's%dv%d' % (self.seed, self.tagctr)

    # -- output -------------------------------------------------------------

    def emit(self, sql):
        self.lines.append(sql.rstrip() + ';')
        self.nstmt += 1
        if self.sess.txn is not None:
            self.sess.txn.n += 1

    def emit_copy(self, sql, rows):
        self.lines.append(sql + ';')
        for r in rows:
            self.lines.append(r)
        self.lines.append('\\.')
        self.nstmt += 1
        if self.sess.txn is not None:
            self.sess.txn.n += 1

    def directive(self, d):
        self.lines.append('--@ ' + d)

    # -- model access -------------------------------------------------------

    def tables(self):
        return [o for o in self.objs.values() if isinstance(o, Table)]

    def views(self):
        return [o for o in self.objs.values() if isinstance(o, View)]

    def seqs(self):
        return [o for o in self.objs.values() if isinstance(o, Seq)]

    def own_relations(self):
        """Every table and materialized view the test made, in the order it
        made them.  This stands in for VACUUM and REINDEX SCHEMA without a
        name, which would also reach the system catalogs or walk pg_class in
        the order its rows lie on disk; neither is the same twice (see
        "Giving the same answers twice" in README.md)."""
        return ['soak_marks'] + [o.name for o in self.objs.values()
                                 if isinstance(o, Table) or (isinstance(o, View) and o.mat)]

    def graph(self):
        adj = {}

        def link(a, b):
            adj.setdefault(a, []).append(b)
            adj.setdefault(b, []).append(a)
        for uid, o in self.objs.items():
            adj.setdefault(uid, [])
            if isinstance(o, Table):
                for c in o.cols:
                    if c.fk:
                        link(uid, c.fk[0])
                    if c.dflt_seq:
                        link(uid, c.dflt_seq)
            elif isinstance(o, View):
                for b in o.bases:
                    link(uid, b)
        return adj

    def closure(self, uids):
        adj = self.graph()
        seen = set()
        todo = sorted(uids)
        while todo:
            u = todo.pop()
            if u in seen:
                continue
            seen.add(u)
            for v in adj.get(u, []):
                if v not in seen:
                    todo.append(v)
        return seen

    def lock(self, *objs):
        """The current session's transaction now holds locks on these objects
        (and, to be safe, on everything connected to them)."""
        s = self.sess
        uids = [o.uid for o in objs if o is not None]
        if s.txn is not None:
            s.txn.locked |= self.closure(uids)

    def touch(self, *objs):
        """Save the state of objects about to change, for ROLLBACK."""
        self.lock(*objs)
        s = self.sess
        if s.name == 's2' and self.S['main'].txn is not None:
            self.S['main'].txn.s2_dirty |= self.closure([o.uid for o in objs if o is not None])
        if s.txn is None:
            return
        saved = s.txn.levels[-1]['saved']
        for o in objs:
            if o is not None and o.uid not in saved:
                saved[o.uid] = copy.deepcopy(self.objs.get(o.uid))

    def create(self, o):
        s = self.sess
        if s.txn is not None:
            saved = s.txn.levels[-1]['saved']
            if o.uid not in saved:
                saved[o.uid] = None
        self.objs[o.uid] = o
        self.lock(o)

    def drop(self, o):
        self.touch(o)
        del self.objs[o.uid]

    def restore(self, txn, frm):
        for lvl in reversed(txn.levels[frm:]):
            for uid in sorted(lvl['saved']):
                saved = lvl['saved'][uid]
                if saved is None:
                    self.objs.pop(uid, None)
                else:
                    self.objs[uid] = saved

    def is_unique(self, t, col):
        for ix in t.indexes:
            if ix.unique and col.uid in ix.deps and col.name != 'id':
                return True
        return False

    def restricted_delete(self, t):
        """Whether deleting from t may fail on a foreign key."""
        for o in self.tables():
            for c in o.cols:
                if c.fk and c.fk[0] == t.uid and c.fk[1] in ('NO ACTION', 'RESTRICT'):
                    return True
        return False

    def referencing(self, t):
        out = []
        for o in self.tables():
            for c in o.cols:
                if c.fk and c.fk[0] == t.uid:
                    out.append((o, c))
        return out

    def view_deps(self, t, col=None):
        out = []
        for v in self.views():
            for tu, cu in v.refs:
                if tu == t.uid and (col is None or cu == col.uid):
                    out.append(v)
                    break
        return out

    def budget(self, t):
        return PART_BUDGET if t.kind != 'plain' else BUDGET

    def covered(self, t, k):
        if t.kind != 'range':
            return True
        for _, lo, hi in t.parts:
            if (lo is None or k >= lo) and k < hi:
                return True
        return t.defpart is not None

    # -- values -------------------------------------------------------------

    def text_raw(self, maxlen=None, nonempty=False):
        k = self.rand()
        if k < 0.06:
            s = ''
        elif k < 0.40:
            s = self.pick(WORDS) + str(self.ri(0, 999))
        elif k < 0.52:
            s = ' '.join(self.pick(WORDS) for _ in range(self.ri(2, 5)))
        elif k < 0.67:
            s = self.pick(MULTI)
        elif k < 0.80:
            s = self.pick(SPECIAL)
        else:
            s = ''.join(self.pick(CHARS) for _ in range(self.ri(1, 30)))
        if maxlen is not None:
            s = s[:maxlen]
        if nonempty and s == '':
            s = 'x'
        return s

    def long_text(self):
        k = self.rand()
        if k < 0.35:
            w = self.pick(WORDS)
            return V('repeat(%s, %d)' % (q(w + ' '), self.ri(300, 2500)), None)
        if k < 0.8:
            return V("(SELECT string_agg(md5(%s || g), '' ORDER BY g) FROM generate_series(1, %d) g)"
                     % (q(self.tag()), self.ri(70, 220)), None)
        s = ''.join(self.pick(CHARS) for _ in range(self.ri(2100, 2600)))
        return V(q(s), s)

    def json_raw(self, depth=0):
        k = self.rand()
        if depth >= 2 or k < 0.45:
            sk = self.rand()
            if sk < 0.3:
                return str(self.ri(-1000, 100000))
            if sk < 0.4:
                return self.pick(['1.50', '-0', '1e3', '0.000001', '12345678901234567890',
                                  '-3.25e-2'])
            if sk < 0.5:
                return self.pick(['true', 'false'])
            if sk < 0.55:
                return 'null'
            return jstr(self.pick(JSTRS))
        if k < 0.7:
            return '[' + ', '.join(self.json_raw(depth + 1) for _ in range(self.ri(0, 4))) + ']'
        keys = self.sample(JKEYS, self.ri(0, 4))
        return '{' + ', '.join('%s: %s' % (jstr(kk), self.json_raw(depth + 1)) for kk in keys) + '}'

    def jsonb_raw(self, container=False):
        k = self.rand()
        if k < 0.7:
            keys = self.sample(JKEYS, self.ri(1, 4))
            return '{' + ', '.join('%s: %s' % (jstr(kk), self.json_raw(1)) for kk in keys) + '}'
        if k < 0.85 or container:
            return '[' + ', '.join(self.json_raw(1) for _ in range(self.ri(0, 4))) + ']'
        return self.json_raw(2)

    def date_raw(self, check=False):
        k = self.rand()
        if k < 0.85:
            return datetime.date.fromordinal(self.ri(693596, 766645)).isoformat()
        if check:
            return self.pick(['infinity', '2024-02-29', '9999-12-31', '1970-01-01'])
        return self.pick(['infinity', '-infinity', '0001-01-01', '0044-03-15 BC',
                          '9999-12-31', '2024-02-29', '1970-01-01'])

    def tstz_raw(self):
        k = self.rand()
        if k < 0.9:
            dt = datetime.datetime(2020, 1, 1) + datetime.timedelta(seconds=self.ri(-10 ** 9, 10 ** 9))
            s = dt.strftime('%Y-%m-%d %H:%M:%S')
            if self.chance(0.3):
                s += '.%06d' % self.ri(0, 999999)
            return s + self.pick(TZS)
        return self.pick(['infinity', '-infinity', 'epoch', '2000-01-01 00:00:00+00',
                          '1901-12-13 20:45:52+00'])

    def interval_raw(self):
        k = self.rand()
        if k < 0.6:
            parts = []
            if self.chance(0.4):
                parts.append('%d years' % self.ri(-5, 30))
            if self.chance(0.5):
                parts.append('%d mons' % self.ri(-11, 11))
            if self.chance(0.6):
                parts.append('%d days' % self.ri(-40, 400))
            if self.chance(0.6) or not parts:
                parts.append('%02d:%02d:%02d' % (self.ri(0, 23), self.ri(0, 59), self.ri(0, 59)))
            return ' '.join(parts)
        if k < 0.75:
            return 'P%dY%dM%dDT%dH%dM' % (self.ri(0, 5), self.ri(0, 11), self.ri(0, 27),
                                          self.ri(0, 23), self.ri(0, 59))
        return self.pick(['0', '1.5 hours', '-3 days', '1 day -02:00:00', 'infinity',
                          '-infinity', '@ 3 days ago', '1 week', '00:00:00.000001'])

    def range_raw(self, t):
        k = self.rand()
        if k < 0.1:
            return 'empty'
        if t == 'int4range':
            a = self.ri(-100, 1000)
            b = a + self.ri(0, 200)
            fa, fb = str(a), str(b)
        else:
            a = self.ri(730000, 740000)
            b = a + self.ri(0, 400)
            fa = datetime.date.fromordinal(a).isoformat()
            fb = datetime.date.fromordinal(b).isoformat()
        if k < 0.2:
            return '[%s,)' % fa
        if k < 0.3:
            return '(,%s]' % fb
        return self.pick('[(') + fa + ',' + fb + self.pick(')]')

    def intarr_raw(self):
        if self.chance(0.08):
            rows = []
            w = self.ri(1, 3)
            for _ in range(2):
                rows.append('{' + ','.join(str(self.ri(-9, 99)) for _ in range(w)) + '}')
            return '{' + ','.join(rows) + '}'
        els = []
        for _ in range(self.ri(0, 6)):
            els.append('NULL' if self.chance(0.1) else str(self.ri(-100, 1000)))
        return '{' + ','.join(els) + '}'

    def textarr_raw(self):
        els = []
        for _ in range(self.ri(0, 5)):
            if self.chance(0.1):
                els.append('NULL')
            else:
                e = self.pick(ARRSTR) if self.chance(0.5) else self.pick(WORDS)
                els.append('"' + e.replace('\\', '\\\\').replace('"', '\\"') + '"')
        return '{' + ','.join(els) + '}'

    def fresh(self, col):
        self.uctr += 1
        u = self.uctr
        t = col.t
        if t == 'int':
            return V(str(1000000 + u), str(1000000 + u))
        if t == 'bigint':
            return V(str(10 ** 12 + u), str(10 ** 12 + u))
        if t in ('numeric', 'num122'):
            s = '%d.5' % u
            return V(q(s), s)
        if t in ('text', 'varchar'):
            s = 'u%d' % u
            return V(q(s), s)
        if t == 'uuid':
            s = as_uuid(md5hex('u%d' % u))
            return V(q(s), s)
        if t == 'date':
            s = datetime.date.fromordinal(730000 + u).isoformat()
            return V(q(s), s)
        if t == 'tstz':
            dt = datetime.datetime(2030, 1, 1) + datetime.timedelta(seconds=u)
            s = dt.strftime('%Y-%m-%d %H:%M:%S+00')
            return V(q(s), s)
        if t == 'bytea':
            s = '\\x%08x' % u
            return V(q(s), s)
        raise Skip()

    def gv(self, t, col, copyable=False, nonull=False):
        """A value for col that satisfies everything the model knows about it."""
        if t is not None and self.is_unique(t, col):
            if not col.notnull and not nonull and self.chance(0.08):
                return NULLV
            return self.fresh(col)
        if not col.notnull and not nonull and self.chance(0.12):
            return NULLV
        ty = col.t
        chk = col.check[0] if col.check else None
        param = col.check[1] if col.check else None
        if ty in ('int', 'smallint', 'bigint'):
            lim = {'int': 2 ** 31, 'smallint': 2 ** 15, 'bigint': 2 ** 63}[ty]
            k = self.rand()
            if k < 0.65:
                v = self.ri(-50, 1000)
            elif k < 0.85:
                v = self.ri(-10 ** 6, 10 ** 6) % lim
            else:
                v = self.pick([0, 1, -1, lim - 1, -lim, lim - 2])
            if chk == 'ge' and v < param:
                v = param + abs(v) % 1000
            if ty == 'smallint':
                v = max(-32768, min(32767, v))
            s = str(v)
            if v == -lim:
                return V(q(s), s)
            return V(s, s)
        if ty in ('numeric', 'num122'):
            k = self.rand()
            if k < 0.7:
                s = '%d.%02d' % (self.ri(-10 ** 5, 10 ** 6), self.ri(0, 99))
                if s.startswith('-0.') or (chk == 'ge' and s.startswith('-')):
                    s = s.lstrip('-')
            elif k < 0.8:
                s = self.pick(['0', '0.005', '1', '-0.01', '9999999999.99', '-9999999999.99'])
            elif ty == 'numeric':
                s = self.pick(['NaN', 'Infinity', '-Infinity', '1e-20',
                               '123456789012345678901234567890.123456789',
                               '3.14159265358979323846264338327950288'])
            else:
                s = self.pick(['NaN', '0.125', '1234.565'])
            if chk == 'ge' and (s.startswith('-')):
                s = s[1:]
            return V(q(s), s)
        if ty == 'text':
            if chk is None and self.chance(0.05) and not copyable and self.long_ok(t, col):
                col.long = True
                return self.long_text()
            s = self.text_raw(param if chk == 'maxlen' else None, chk == 'nonempty')
            return V(q(s), s)
        if ty == 'varchar':
            s = self.text_raw(col.n, chk == 'nonempty')
            return V(q(s), s)
        if ty == 'bool':
            s = self.pick(['true', 'false', 'true', 'false', 'yes', 'off', 't', '0'])
            return V(q(s) if s not in ('true', 'false') else s, s)
        if ty == 'date':
            s = self.date_raw(chk == 'dge')
            return V(q(s), s)
        if ty == 'tstz':
            s = self.tstz_raw()
            return V(q(s), s)
        if ty == 'interval':
            s = self.interval_raw()
            return V(q(s), s)
        if ty == 'uuid':
            tg = self.tag()
            s = as_uuid(md5hex(tg))
            if self.chance(0.5):
                return V('md5(%s)::uuid' % q(tg), s)
            if self.chance(0.2):
                s = s.upper()
            return V(q(s), s)
        if ty == 'bytea':
            if self.chance(0.05) and not copyable and self.long_ok(t, col):
                col.long = True
                if self.chance(0.5):
                    return V("decode(repeat(md5(%s), %d), 'hex')" % (q(self.tag()), self.ri(100, 400)), None)
                return V("(SELECT string_agg(sha256((%s || g)::bytea), ''::bytea ORDER BY g) "
                         "FROM generate_series(1, %d) g)" % (q(self.tag()), self.ri(70, 150)), None)
            s = '\\x' + ''.join('%02x' % self.ri(0, 255) for _ in range(self.ri(0, 12)))
            return V(q(s), s)
        if ty == 'jsonb':
            s = self.jsonb_raw(chk == 'jcont')
            return V(q(s), s)
        if ty == 'intarr':
            s = self.intarr_raw()
            return V(q(s), s)
        if ty == 'textarr':
            s = self.textarr_raw()
            return V(q(s), s)
        if ty == 'mood':
            s = self.pick(self.enum.labels)
            return V(q(s), s)
        if ty in ('int4range', 'daterange'):
            s = self.range_raw(ty)
            return V(q(s), s)
        raise AssertionError(ty)

    def long_ok(self, t, col):
        """Whether col may get a value of several kilobytes: not when an
        index other than hash or GIN holds its values (a b-tree entry must
        fit in a third of a page)."""
        if t is None:
            return False
        for ix in t.indexes:
            if col.uid in ix.deps and ix.kind not in ('hash', 'gin'):
                return False
        return True

    def bad_value(self, col):
        """A literal that the column's type will not accept, or None."""
        ty = col.t
        if ty in ('int', 'smallint', 'bigint'):
            return self.pick(["'12abc'", "'9999999999999999999999'", "''", "'1.5'"])
        if ty in ('numeric',):
            return self.pick(["'1.2.3'", "'abc'"])
        if ty == 'num122':
            return self.pick(["'12345678901.5'", "'x'", "'Infinity'"])
        if ty == 'varchar':
            return q('v' * (col.n + self.ri(1, 5)))
        if ty == 'bool':
            return "'maybe'"
        if ty == 'date':
            return self.pick(["'2024-02-30'", "'yesterday-ish'", "'2024-13-01'"])
        if ty == 'tstz':
            return self.pick(["'2024-01-01 25:00:00'", "'not a time'"])
        if ty == 'interval':
            return self.pick(["'1 fortnight'", "'P1X'"])
        if ty == 'uuid':
            return self.pick(["'not-a-uuid'", "'0123'"])
        if ty == 'bytea':
            return "'\\xZZ'"
        if ty == 'jsonb':
            return self.pick(["'{\"a\": }'", "'{bad'", "'{\"a\": \"\\u0000\"}'", "'[1,2'"])
        if ty == 'intarr':
            return self.pick(["'{1,a}'", "'{{1,2},{3}}'", "'1,2'"])
        if ty == 'textarr':
            return "'{\"unterminated}'"
        if ty == 'mood':
            return "'furious'"
        if ty == 'int4range':
            return self.pick(["'[5,1]'", "'[1,2,3]'"])
        if ty == 'daterange':
            return "'[2024-02-01,2024-01-01)'"
        return None

    def violating(self, t, col):
        """A literal of the right type that breaks a constraint, or None."""
        if col.notnull and col.name != 'id' and not col.ident and not col.gen:
            if self.chance(0.5) or not col.check:
                return 'NULL'
        if col.check:
            kind, param, _ = col.check
            if kind == 'ge':
                return str(param - self.ri(1, 50))
            if kind == 'maxlen':
                return q('m' * (param + self.ri(1, 9)))
            if kind == 'nonempty':
                return "''"
            if kind == 'dge':
                return self.pick(["'1800-01-01'", "'-infinity'"])
            if kind == 'jcont':
                return "'5'"
            if kind == 'card':
                return q('{' + ','.join(str(i) for i in range(self.ri(9, 12))) + '}')
        if col.fk:
            return '-1'
        return None

    # -- expressions over columns ------------------------------------------

    def lit(self, col):
        """A literal for comparisons (never NULL, never an expression)."""
        save = col.notnull
        col.notnull = True
        try:
            while True:
                v = self.gv(None, col, copyable=True)
                if v.raw is not None:
                    return v.sql
        finally:
            col.notnull = save

    def pred(self, col, p=''):
        c = p + col.name
        f = FAM[col.t]
        if self.chance(0.08):
            return '%s IS %sNULL' % (c, self.pick(['', 'NOT ']))
        if f == 'int':
            k = self.rand()
            if k < 0.3:
                return '%s > %d' % (c, self.ri(-50, 900))
            if k < 0.55:
                a = self.ri(-50, 900)
                return '%s BETWEEN %d AND %d' % (c, a, a + self.ri(0, 300))
            if k < 0.8:
                return '%s %% 3 = %d' % (c, self.ri(0, 2))
            return '%s IN (%d, %d, %d)' % (c, self.ri(0, 100), self.ri(0, 1000), self.ri(-50, 50))
        if f == 'num':
            k = self.rand()
            if k < 0.5:
                return "%s > %d" % (c, self.ri(-1000, 10000))
            if k < 0.8:
                a = self.ri(-1000, 100000)
                return '%s BETWEEN %d AND %d' % (c, a, a + self.ri(0, 100000))
            return "%s = 'NaN'" % c
        if f == 'text':
            return self.pick([
                "%s LIKE '%s%%'" % (c, self.pick('abcdekmpqz')),
                "%s ILIKE '%%%s%%'" % (c, self.pick(['a', 'e', 'o', 'ü', ' '])),
                'length(%s) > %d' % (c, self.ri(0, 12)),
                "%s = ''" % c,
                "%s >= '%s'" % (c, self.pick('abcmnz')),
                "%s ~ '^[a-f]'" % c,
            ])
        if f == 'bool':
            return self.pick([c, 'NOT ' + c, '%s IS DISTINCT FROM true' % c])
        if f == 'date':
            return self.pick(["%s < %s" % (c, self.lit(col)), "extract(year FROM %s) > %d" % (c, self.ri(1950, 2050)),
                              "%s BETWEEN '2000-01-01' AND %s" % (c, self.lit(col))])
        if f == 'tstz':
            return self.pick(["%s >= %s" % (c, self.lit(col)), "extract(hour FROM %s) < 12" % c])
        if f == 'interval':
            return self.pick(["%s > interval '1 day'" % c, "%s < interval '%d hours'" % (c, self.ri(1, 400))])
        if f == 'uuid':
            return self.pick(["%s::text LIKE '%s%%'" % (c, self.pick('0123456789abcdef')),
                              "%s < '%s'" % (c, as_uuid(md5hex(self.tag())))])
        if f == 'bytea':
            return self.pick(['length(%s) > %d' % (c, self.ri(0, 8)), "%s > '\\x80'" % c])
        if f == 'jsonb':
            return self.pick(["%s ? '%s'" % (c, self.pick(['a', 'b', 'k', 'name'])),
                              "%s @> '{\"a\": %d}'" % (c, self.ri(0, 5)),
                              "%s ->> 'n' IS NOT NULL" % c,
                              "jsonb_typeof(%s) = 'array'" % c,
                              "%s @? '$.** ? (@ == \"x\")'" % c])
        if f == 'arr':
            if col.t == 'intarr':
                return self.pick(["%s && '{%d,%d,%d}'" % (c, self.ri(-9, 100), self.ri(0, 500), self.ri(0, 1000)),
                                  'cardinality(%s) > %d' % (c, self.ri(0, 4)),
                                  '%d = ANY (%s)' % (self.ri(0, 99), c)])
            return self.pick(["%s @> '{%s}'" % (c, self.pick(WORDS)), 'cardinality(%s) > %d' % (c, self.ri(0, 3)),
                              "'b c' = ANY (%s)" % c])
        if f == 'enum':
            return self.pick(["%s = 'ok'" % c, "%s >= 'ok'" % c, "%s <> 'sad'" % c])
        if f == 'range':
            if col.t == 'int4range':
                return self.pick(['%s @> %d' % (c, self.ri(0, 900)), 'isempty(%s)' % c,
                                  "%s && '[%d,%d)'" % (c, self.ri(0, 400), self.ri(400, 900)),
                                  'lower(%s) > %d' % (c, self.ri(0, 900))])
            return self.pick(["%s @> date '2010-06-01'" % c, 'isempty(%s)' % c, 'upper_inf(%s)' % c])
        raise AssertionError(col.t)

    def disp(self, col, p=''):
        c = p + col.name
        f = FAM[col.t]
        if f == 'text':
            return 'left(%s, 16)' % c if self.chance(0.85) else 'md5(%s)' % c
        if f == 'bytea':
            return self.pick(['md5(%s)' % c, 'length(%s)' % c, 'substr(%s, 1, 6)' % c])
        return c

    def grp(self, col, p=''):
        c = p + col.name
        f = FAM[col.t]
        if col.t in ('int', 'smallint', 'bigint'):
            return '%s %% %d' % (c, self.ri(3, 9))
        if f == 'num':
            return "floor(%s / 1000)" % c
        if f == 'text':
            return self.pick(['left(%s, 1)' % c, 'length(%s) %% 4' % c])
        if f == 'bool':
            return c
        if f == 'date':
            return 'extract(year FROM %s) > 2000' % c
        if f == 'tstz':
            return 'extract(dow FROM %s)' % c
        if f == 'interval':
            return "%s > interval '1 day'" % c
        if f == 'uuid':
            return 'left(%s::text, 1)' % c
        if f == 'bytea':
            return 'length(%s)' % c
        if f == 'jsonb':
            return 'jsonb_typeof(%s)' % c
        if f == 'arr':
            return 'cardinality(%s)' % c
        if f == 'enum':
            return c
        return 'isempty(%s)' % c

    def agg(self, col, p=''):
        c = p + col.name
        f = FAM[col.t]
        if f in ('int', 'num'):
            return self.pick(['sum(%s)' % c, 'min(%s)' % c, 'max(%s)' % c, 'avg(%s)' % c, 'count(%s)' % c])
        if f == 'text':
            return self.pick(['min(%s)' % c, 'max(length(%s))' % c,
                              "left(string_agg(left(%s, 4), ',' ORDER BY %sid), 40)" % (c, p)])
        if f == 'bool':
            return self.pick(['bool_and(%s)' % c, 'count(*) FILTER (WHERE %s)' % c])
        if f in ('date', 'tstz', 'interval', 'enum'):
            return self.pick(['min(%s)' % c, 'max(%s)' % c])
        if f == 'uuid':
            return 'count(DISTINCT %s)' % c
        if f == 'bytea':
            return 'max(length(%s))' % c
        if f == 'jsonb':
            return "count(*) FILTER (WHERE %s ? 'a')" % c
        if f == 'arr':
            return 'sum(cardinality(%s))' % c
        return 'count(*) FILTER (WHERE isempty(%s))' % c

    def upd_expr(self, t, col, p=''):
        """(expression, may produce NULL) for SET col = ..."""
        c = p + col.name
        if self.chance(0.4) or col.check is not None and col.check[0] != 'ge':
            v = self.gv(t, col)
            return v.sql, v.null
        ty = col.t
        if ty in ('int', 'smallint', 'bigint'):
            return '(%s %% 1000) + 1' % c, False
        if ty == 'numeric':
            return 'round(%s / 3, 4)' % c, False
        if ty == 'num122':
            return 'round(%s / 2, 2)' % c, False
        if ty == 'text':
            return self.pick(["%s || '+'" % c, 'upper(%s)' % c, 'reverse(%s)' % c]), False
        if ty == 'varchar':
            return "left(%s || 'x', %d)" % (c, col.n), False
        if ty == 'bool':
            return 'NOT %s' % c, False
        if ty == 'date':
            return '%s + %d' % (c, self.ri(1, 40)), False
        if ty == 'tstz':
            return "%s + interval '1 hour 30 minutes'" % c, False
        if ty == 'interval':
            return self.pick(['%s * 2' % c, '-%s' % c]), False
        if ty == 'bytea':
            return "%s || '\\x00ff'::bytea" % c, False
        if ty == 'jsonb':
            return "%s || '{\"u\": %d}'" % (c, self.ri(0, 9)), False
        if ty in ('intarr', 'textarr'):
            return '%s[1:2]' % c, False
        if ty == 'int4range':
            return "%s * '[0,500)'::int4range" % c, False
        if ty == 'daterange':
            return "%s * '[2000-01-01,2030-01-01)'::daterange" % c, False
        v = self.gv(t, col)
        return v.sql, v.null

    def fkexpr(self, col, k=None):
        parent = self.objs.get(col.fk[0])
        if k is None:
            k = self.some_key(parent)
        return '(SELECT min(id) FROM %s WHERE id >= %d)' % (parent.name, k)

    def some_key(self, t):
        if t.keys and self.chance(0.9):
            return self.pick(sorted(t.keys))
        return self.ri(1, max(1, t.next_id))

    def cell(self, t, col, k, copyable=False):
        if col.name == 'id':
            return V(str(k), str(k))
        if col.fk:
            if copyable or self.chance(0.1):
                return NULLV
            return V(self.fkexpr(col), None)
        return self.gv(t, col, copyable)

    def writable_cols(self, t):
        return [c for c in t.cols if not c.ident and not c.gen]

    def settable_cols(self, t):
        return [c for c in t.cols if c.name != 'id' and not c.ident and not c.gen]

    # -- ids ----------------------------------------------------------------

    def alloc_ids(self, t, n):
        ids = []
        if self.chance(0.15) and t.next_id > 20:
            tries = 0
            lo = max(1, t.next_id - 400)
            while len(ids) < n and tries < 4 * n:
                tries += 1
                k = self.ri(lo, t.next_id - 1)
                if k not in t.keys and k not in ids and self.covered(t, k):
                    ids.append(k)
            ids.sort()
        while len(ids) < n:
            ids.append(t.next_id)
            t.next_id += 1
            if self.chance(0.05):
                t.next_id += self.ri(1, 5)
        return ids

    def ensure_parts(self, t, maxid):
        """Partitions for every id up to maxid (range-partitioned tables)."""
        if t.kind != 'range':
            return
        if t.parts and maxid < t.parts[-1][2]:
            return
        self.touch(t)
        while not t.parts or maxid >= t.parts[-1][2]:
            lo = t.parts[-1][2] if t.parts else 0
            hi = lo + PART_WIDTH
            t.pctr += 1
            pn = '%s_p%d' % (t.name, t.pctr)
            self.emit('CREATE TABLE %s PARTITION OF %s FOR VALUES FROM (%d) TO (%d)' % (pn, t.name, lo, hi))
            t.parts.append([pn, lo, hi])

    # -- choosing -------------------------------------------------------------

    def ctx_for(self, sess):
        main = self.S['main']
        excluded = set()
        restricted = False
        if sess.name == 's2' and main.txn is not None:
            excluded = self.closure(main.txn.locked)
            restricted = True
        if sess.name == 'main' and main.txn is not None and main.txn.iso != 'READ COMMITTED':
            # A snapshot older than what the second session wrote: keep away.
            excluded = self.closure(main.txn.s2_dirty)
        tables = [t for t in self.tables() if t.uid not in excluded]
        views = [v for v in self.views() if v.uid not in excluded]
        ctx = Ctx(sess, tables, views, not restricted, restricted)
        ctx.excluded = excluded
        return ctx

    def pick_table(self, ctx, kinds=None):
        ts = ctx.tables
        if kinds is not None:
            ts = [t for t in ts if t.kind in kinds]
        if not ts:
            raise Skip()
        return self.pick(ts)

    # -----------------------------------------------------------------------
    # Writes

    def op_insert(self, ctx, fail):
        t = self.pick_table(ctx)
        if len(t.keys) > self.budget(t) - 50:
            return self.op_shrink(ctx, t)
        n = self.wpick([(1, 4), (self.ri(2, 5), 4), (self.ri(6, 40), 2)])
        cols = []
        for c in self.writable_cols(t):
            omittable = (c.default is not None or c.dflt_seq or not c.notnull) and c.name != 'id'
            if omittable and self.chance(0.2):
                continue
            cols.append(c)
        ids = self.alloc_ids(t, n)
        rows = [[self.cell(t, c, k) for c in cols] for k in ids]
        extra = ''
        if fail:
            kind = self.pick(['dup', 'viol', 'bad', 'part', 'ident', 'arity', 'wrongtype'])
            if kind == 'dup' and t.keys:
                rows[-1][0] = V(str(self.pick(sorted(t.keys))), None)
            elif kind == 'dup':
                rows.append(list(rows[-1]))
            elif kind == 'viol':
                cands = [(i, c) for i, c in enumerate(cols) if self.violating(t, c)]
                if not cands:
                    raise Skip()
                i, c = self.pick(cands)
                rows[-1][i] = V(self.violating(t, c), None)
            elif kind == 'bad':
                cands = [(i, c) for i, c in enumerate(cols) if c.name != 'id' and self.bad_value(c)]
                if not cands:
                    raise Skip()
                i, c = self.pick(cands)
                rows[self.ri(0, len(rows) - 1)][i] = V(self.bad_value(c), None)
            elif kind == 'part':
                if t.kind != 'range' or t.defpart:
                    raise Skip()
                lo = t.parts[0][1] if t.parts else None
                rows[0][0] = V(str(lo - 1 if lo is not None else 10 ** 7), None)
            elif kind == 'ident':
                ic = [c for c in t.cols if c.ident or c.gen]
                if not ic:
                    raise Skip()
                cols = cols + [ic[0]]
                for r in rows:
                    r.append(V(str(self.ri(1, 100)), None))
            elif kind == 'arity':
                rows[0].append(V('0', None))
            else:
                cands = [(i, c) for i, c in enumerate(cols) if FAM[c.t] in ('int', 'num', 'jsonb', 'date', 'uuid')]
                if not cands:
                    raise Skip()
                i, c = self.pick(cands)
                # Of a type the column does not take (and nothing that reads
                # the clock, which would make the answer depend on the day).
                wrong = {'int': ['true', "'{}'::jsonb", 'ARRAY[1]'], 'num': ['true', "'{}'::jsonb", 'ARRAY[1]'],
                         'jsonb': ['true', 'ARRAY[1]', "date '2020-01-01'"], 'date': ['true', "'{}'::jsonb", 'ARRAY[1]'],
                         'uuid': ['true', 'ARRAY[1]', '42']}[FAM[c.t]]
                rows[0][i] = V(self.pick(wrong), None)
        else:
            self.ensure_parts(t, max(ids))
        if self.chance(0.3):
            rc = [c for c in t.cols[1:] if not c.fk]
            extra = ' RETURNING id' + ''.join(', ' + self.disp(c) for c in self.sample(rc, 2))
        sql = 'INSERT INTO %s (%s) VALUES ' % (t.name, ', '.join(c.name for c in cols))
        sql += ',\n    '.join('(' + ', '.join(v.sql for v in r) + ')' for r in rows) + extra
        self.lock(t)
        if not fail:
            self.touch(t)
            t.keys.update(ids)
            for i, c in enumerate(cols):
                if any(r[i].null for r in rows):
                    c.may_null = True
            for c in t.cols:
                if c not in cols and c.default is None and not c.dflt_seq and not c.ident and not c.gen:
                    c.may_null = True
        self.emit(sql)
        return True

    def series_expr(self, t, col, a, ubase, m):
        """(expression in g, may be NULL) for col, one row per g."""
        ty = col.t
        if self.is_unique(t, col):
            u = '(%d + g - %d)' % (ubase + 1, a)
            if ty == 'int':
                return '1000000 + %s' % u, False
            if ty == 'bigint':
                return '1000000000000 + %s' % u, False
            if ty in ('numeric', 'num122'):
                return '%s + 0.5' % u, False
            if ty in ('text', 'varchar'):
                return "'u' || %s" % u, False
            if ty == 'uuid':
                return "md5('u' || %s)::uuid" % u, False
            if ty == 'date':
                return "date '%s' + %s" % (datetime.date.fromordinal(730000).isoformat(), u), False
            if ty == 'tstz':
                return "timestamptz '2030-01-01 00:00:00+00' + %s * interval '1 second'" % u, False
            if ty == 'bytea':
                return "decode(lpad(to_hex(%s), 8, '0'), 'hex')" % u, False
            raise Skip()
        chk = col.check[0] if col.check else None
        if ty in ('int', 'smallint', 'bigint'):
            e = '(g * %d) %% 1000' % m
        elif ty == 'numeric':
            e = 'round(((g * %d) %% 100000) / 7.0, 3)' % m
        elif ty == 'num122':
            e = 'round(((g * %d) %% 100000) / 7.0, 2)' % m
        elif ty == 'text':
            e = "'r' || ((g * %d) %% 997)" % m if chk == 'maxlen' else self.pick(["'r' || ((g * %d) %% 997)" % m, 'md5(g::text)'])
        elif ty == 'varchar':
            e = 'left(md5(g::text), %d)' % col.n
        elif ty == 'bool':
            e = 'g %% %d = 0' % (m % 5 + 2)
        elif ty == 'date':
            e = "date '2020-01-01' + (g * %d) %% 3000" % m
        elif ty == 'tstz':
            e = "timestamptz '2020-01-01 00:00:00+00' + g * interval '%d minutes'" % m
        elif ty == 'interval':
            e = 'make_interval(days => g %% 30, secs => (g * %d) %% 60)' % m
        elif ty == 'uuid':
            e = "md5(g::text || '%s')::uuid" % self.tag()
        elif ty == 'bytea':
            e = "decode(md5(g::text), 'hex')"
        elif ty == 'jsonb':
            e = "jsonb_build_object('n', g, 'a', g %% %d, 'tags', jsonb_build_array('x', g %% 3))" % (m % 7 + 2)
        elif ty == 'intarr':
            e = 'ARRAY[g %% 10, g %% 7, (g * %d) %% 100]' % m
        elif ty == 'textarr':
            e = "ARRAY['a' || g % 5, 'b']"
        elif ty == 'mood':
            e = "(ARRAY['sad', 'ok', 'happy'])[1 + g % 3]::mood"
        elif ty == 'int4range':
            e = 'int4range(g % 100, g % 100 + g % 13)'
        else:
            e = "daterange(date '2020-01-01' + g % 500, date '2020-01-01' + g % 500 + 30)"
        nul = False
        if ty in ('text', 'bytea') and chk is None and self.long_ok(t, col) and self.chance(0.3):
            col.long = True
            if ty == 'text':
                e = "CASE WHEN g %% %d = 0 THEN repeat(md5(g::text), 80) WHEN g %% %d = 0 THEN (SELECT string_agg(md5(g::text || i), '' ORDER BY i) FROM generate_series(1, 90) i) ELSE %s END" % (
                    self.ri(20, 60), self.ri(61, 150), e)
            else:
                e = "CASE WHEN g %% %d = 0 THEN decode(repeat(md5(g::text), 150), 'hex') ELSE %s END" % (self.ri(20, 60), e)
        if not col.notnull and self.chance(0.3):
            e = 'CASE WHEN g %% %d = 0 THEN NULL ELSE %s END' % (self.ri(3, 13), e)
            nul = True
        return e, nul

    def op_insert_series(self, ctx, fail):
        t = self.pick_table(ctx)
        n = self.ri(50, 1500)
        if len(t.keys) + n > self.budget(t):
            return self.op_shrink(ctx, t)
        a = t.next_id
        b = a + n - 1
        m = self.pick([7, 13, 31, 97, 7919])
        ubase = self.uctr
        cols = []
        exprs = []
        nulls = []
        for c in self.writable_cols(t):
            if c.name == 'id':
                e, nul = 'g', False
            elif c.fk:
                p = self.objs[c.fk[0]]
                e, nul = '(SELECT min(id) FROM %s WHERE id >= (g * %d) %% %d)' % (p.name, m, max(2, p.next_id)), True
            elif (c.default is not None or c.dflt_seq) and self.chance(0.3):
                continue
            else:
                e, nul = self.series_expr(t, c, a, ubase, m)
            cols.append(c)
            exprs.append(e)
            nulls.append(nul)
        self.uctr += n
        if fail:
            k = [i for i, c in enumerate(cols) if c.name != 'id']
            if not k:
                raise Skip()
            i = self.pick(k)
            c = cols[i]
            v = self.violating(t, c) or self.bad_value(c)
            if v is None:
                raise Skip()
            exprs[i] = 'CASE WHEN g = %d THEN %s ELSE %s END' % (self.ri(a, b), v, exprs[i])
        sql = 'INSERT INTO %s (%s) SELECT %s FROM generate_series(%d, %d) g' % (
            t.name, ', '.join(c.name for c in cols), ', '.join(exprs), a, b)
        self.lock(t)
        if not fail:
            self.ensure_parts(t, b)
            self.touch(t)
            t.next_id = b + 1 + self.ri(0, 5)
            t.keys.update(range(a, b + 1))
            for c, nul in zip(cols, nulls):
                if nul:
                    c.may_null = True
            for c in t.cols:
                if c not in cols and c.default is None and not c.dflt_seq and not c.ident and not c.gen:
                    c.may_null = True
        else:
            t.next_id = b + 1
        self.emit(sql)
        return True

    def op_parallel(self, ctx, fail):
        """A read of one table with parallel workers.  Only plain scans of a
        single table, so that no page is pinned by two processes at once (a
        page that one process holds cannot be pruned by another, and which
        process gets there first is timing)."""
        if fail:
            return False
        t = self.pick_table(ctx)
        self.lock(t)
        cs = [c for c in t.cols if c.name != 'id']
        k = self.rand()
        if k < 0.4 or not cs:
            q_ = 'SELECT count(*), sum(hashtext(t::text)), min(id), max(id) FROM %s t' % t.name
        elif k < 0.75:
            c = self.pick(cs)
            g = self.grp(self.pick(cs))
            q_ = 'SELECT %s AS g, count(*), %s FROM %s GROUP BY 1 ORDER BY 1 NULLS FIRST LIMIT 20' % (
                g, self.agg(c), t.name)
        else:
            c = self.pick(cs)
            q_ = 'SELECT id, %s FROM %s WHERE %s ORDER BY id LIMIT %d' % (self.disp(c), t.name, self.pred(c),
                                                                       self.ri(5, 20))
        sets = ['parallel_setup_cost = 0', 'parallel_tuple_cost = 0', 'min_parallel_table_scan_size = 0',
                'enable_indexscan = off', 'enable_bitmapscan = off', 'enable_indexonlyscan = off']
        if ctx.in_txn:
            for x in sets:
                self.emit('SET LOCAL ' + x)
        else:
            for x in sets:
                self.emit('SET ' + x)
        if self.chance(0.4):
            self.emit('EXPLAIN (COSTS OFF) ' + q_)
        self.emit(q_)
        self.emit('RESET ALL')
        return True

    def op_shrink(self, ctx, t):
        if not self.restricted_delete(t) and t.keys:
            ks = sorted(t.keys)
            mid = ks[len(ks) // 2]
            self.touch(t)
            self.emit('DELETE FROM %s WHERE id < %d' % (t.name, mid))
            t.keys = set(k for k in ks if k >= mid)
            return True
        if not ctx.ddl_ok:
            raise Skip()
        return self.truncate(ctx, [t], cascade=True)

    def op_insert_select(self, ctx, fail):
        t = self.pick_table(ctx)
        s = self.pick(ctx.tables)
        if not s.keys:
            raise Skip()
        ks = sorted(s.keys)
        i = self.ri(0, len(ks) - 1)
        j = min(len(ks) - 1, i + self.ri(0, 150))
        a, b = ks[i], ks[j]
        n_up = j - i + 1
        if len(t.keys) + n_up > self.budget(t):
            return self.op_shrink(ctx, t)
        base = t.next_id - 1
        exprs = []
        cols = []
        nulls = []
        for c in self.writable_cols(t):
            if c.name == 'id':
                e = '%d + row_number() OVER (ORDER BY s.id)' % base
                nul = False
            elif c.fk:
                if self.chance(0.5):
                    e, nul = 'NULL', True
                else:
                    e, nul = self.fkexpr(c), True
            elif self.is_unique(t, c):
                if c.notnull:
                    raise Skip()
                e, nul = 'NULL', True
            else:
                same = [x for x in s.cols if x.t == c.t and x.name != 'id' and not x.fk
                        and (x.t != 'varchar' or x.n <= c.n) and (not x.long or self.long_ok(t, c))]
                if same and c.check is None and self.chance(0.7):
                    x = self.pick(same)
                    e = 's.' + x.name
                    nul = x.may_null
                    c.long = c.long or x.long
                    if c.notnull and x.may_null:
                        e = 'coalesce(%s, %s)' % (e, self.gv(t, c, nonull=True).sql)
                        nul = False
                elif c.default is not None and self.chance(0.3):
                    e, nul = 'DEFAULT', False
                else:
                    v = self.gv(t, c)
                    e, nul = v.sql, v.null
            if e == 'DEFAULT':
                continue
            cols.append(c)
            exprs.append(e)
            nulls.append(nul)
        if fail:
            if self.chance(0.5) and len(exprs) > 1:
                exprs.pop()
            else:
                cands = [k for k, c in enumerate(cols) if FAM[c.t] in ('int', 'num', 'date', 'bool')]
                if not cands:
                    raise Skip()
                k = self.pick(cands)
                exprs[k] = self.pick(["'x'::text", "'{}'::jsonb", 'ARRAY[1, 2]'])
        else:
            self.ensure_parts(t, base + n_up)
        sql = 'INSERT INTO %s (%s) SELECT %s FROM %s s WHERE s.id BETWEEN %d AND %d' % (
            t.name, ', '.join(c.name for c in cols), ', '.join(exprs), s.name, a, b)
        self.lock(t, s)
        if not fail:
            self.touch(t)
            t.keys.update(range(base + 1, base + n_up + 1))
            t.next_id = base + n_up + 1 + self.ri(0, 3)
            for c, nul in zip(cols, nulls):
                if nul:
                    c.may_null = True
        self.emit(sql)
        return True

    def op_upsert(self, ctx, fail):
        t = self.pick_table(ctx)
        n = self.ri(1, 6)
        if len(t.keys) + n > self.budget(t):
            return self.op_shrink(ctx, t)
        ks = sorted(t.keys)
        ids = []
        for _ in range(n):
            if ks and self.chance(0.5):
                k = self.pick(ks)
                if k not in ids:
                    ids.append(k)
        ids += self.alloc_ids(t, n - len(ids))
        cols = [c for c in self.writable_cols(t)
                if c.name == 'id' or c.notnull or self.chance(0.7)]
        rows = [[self.cell(t, c, k) for c in cols] for k in ids]
        upd = [c for c in cols if c.name != 'id' and not c.fk]
        if fail:
            rows.append(list(rows[0]))
            if not upd:
                raise Skip()
        target = '(id)' if self.chance(0.7) or not t.pk_name else 'ON CONSTRAINT %s' % t.pk_name
        if upd and (fail or self.chance(0.6)):
            sets = self.sample(upd, self.ri(1, len(upd)))
            action = 'DO UPDATE SET ' + ', '.join('%s = EXCLUDED.%s' % (c.name, c.name) for c in sets)
            if self.chance(0.3):
                w = sets[0]
                action += ' WHERE %s.%s IS DISTINCT FROM EXCLUDED.%s' % (t.name, w.name, w.name)
        else:
            action = 'DO NOTHING'
        sql = 'INSERT INTO %s AS %s (%s) VALUES ' % (t.name, t.name, ', '.join(c.name for c in cols))
        sql += ', '.join('(' + ', '.join(v.sql for v in r) + ')' for r in rows)
        sql += ' ON CONFLICT %s %s' % (target, action)
        if self.chance(0.5):
            # xmax cannot be read through a partitioned table.
            sql += ' RETURNING id' + (', (xmax = 0) AS inserted' if t.kind == 'plain' else '')
        self.lock(t)
        if not fail:
            self.ensure_parts(t, max(ids))
            self.touch(t)
            t.keys.update(ids)
            for i, c in enumerate(cols):
                if any(r[i].null for r in rows):
                    c.may_null = True
            for c in t.cols:
                if c not in cols and c.default is None and not c.dflt_seq and not c.ident and not c.gen:
                    c.may_null = True
        self.emit(sql)
        return True

    def where_for(self, ctx, t, kind):
        if kind == 'key':
            return 'id = %d' % self.some_key(t)
        if kind == 'range':
            a = self.some_key(t)
            return 'id BETWEEN %d AND %d' % (a, a + self.ri(0, 60))
        cols = [c for c in t.cols if c.name != 'id']
        if not cols:
            return 'id %% %d = 0' % self.ri(2, 9)
        w = self.pred(self.pick(cols))
        if self.chance(0.5):
            w += ' AND id %% %d = %d' % (self.ri(2, 5), self.ri(0, 1))
        return w

    def set_list(self, ctx, t, single, p=''):
        cols = [c for c in self.settable_cols(t) if single or not self.is_unique(t, c)]
        if not cols:
            raise Skip()
        sets = []
        nulls = []
        for c in self.sample(cols, self.ri(1, min(3, len(cols)))):
            if c.fk:
                if self.chance(0.3):
                    sets.append((c, 'NULL'))
                    nulls.append(c)
                else:
                    sets.append((c, self.fkexpr(c)))
                    nulls.append(c)
                continue
            if single and self.is_unique(t, c):
                v = self.gv(t, c)
                e, nul = v.sql, v.null
            else:
                e, nul = self.upd_expr(t, c, p)
            sets.append((c, e))
            if nul:
                nulls.append(c)
        return sets, nulls

    def fail_sets(self, t, sets, kind):
        """Turn a SET list into one that fails, or raise Skip."""
        opts = []
        for c in self.settable_cols(t):
            v = self.violating(t, c)
            if v:
                opts.append((c, v))
            b = self.bad_value(c)
            if b:
                opts.append((c, b))
        if kind == 'key' and t.keys and len(t.keys) > 1:
            opts.append((t.idcol(), str(self.pick(sorted(t.keys)))))
        if not opts:
            raise Skip()
        c, v = self.pick(opts)
        return [(c, v)]

    def returning(self, t, single):
        rc = [c for c in t.cols[1:]]
        p = t.name + '.'
        return ' RETURNING %sid' % p + ''.join(', ' + self.disp(c, p) for c in self.sample(rc, 2))

    def wrap(self, sql, t):
        """A data-modifying statement with RETURNING, its rows put in order."""
        if self.chance(0.5):
            return 'WITH m AS (%s) SELECT * FROM m ORDER BY id LIMIT %d' % (sql, self.ri(5, 20))
        return 'WITH m AS (%s) SELECT count(*), sum(id), min(id), max(id) FROM m' % sql

    def op_update(self, ctx, fail, kind):
        t = self.pick_table(ctx)
        single = kind == 'key'
        sets, nulls = self.set_list(ctx, t, single, t.name + '.' if kind in ('from', 'subsel') else '')
        if fail:
            sets = self.fail_sets(t, sets, kind)
            nulls = []
        others = [o for o in ctx.tables if o.uid != t.uid]
        if kind == 'from':
            fks = [c for c in t.cols if c.fk and self.objs.get(c.fk[0]) in ctx.tables]
            if fks and self.chance(0.6):
                fc = self.pick(fks)
                p = self.objs[fc.fk[0]]
                pc = [c for c in p.cols if c.name != 'id']
                w = 'p.id = %s.%s' % (t.name, fc.name)
                if pc:
                    w += ' AND ' + self.pred(self.pick(pc), 'p.')
                src = p
            else:
                if not others:
                    raise Skip()
                src = self.pick(others)
                a = self.some_key(t)
                w = 's.id = %s.id AND s.id BETWEEN %d AND %d' % (t.name, a, a + self.ri(5, 80))
                # Copy a column of the same type across when there is one.
                cands = [(c, x) for c, _ in sets for x in src.cols
                         if x.t == c.t and x.name != 'id' and not fail and c.check is None
                         and not c.fk and not self.is_unique(t, c) and (c.t != 'varchar' or x.n <= c.n)
                         and (not x.long or self.long_ok(t, c))]
                if cands and self.chance(0.6):
                    c, x = self.pick(cands)
                    c.long = c.long or x.long
                    if c.notnull and x.may_null:
                        e = 'coalesce(s.%s, %s)' % (x.name, self.gv(t, c, nonull=True).sql)
                    else:
                        e = 's.%s' % x.name
                        if x.may_null:
                            nulls.append(c)
                    sets = [(cc, e if cc is c else ee) for cc, ee in sets]
            alias = 'p' if 'p.id' in w else 's'
            sql = 'UPDATE %s SET %s FROM %s %s WHERE %s' % (
                t.name, ', '.join('%s = %s' % (c.name, e) for c, e in sets), src.name, alias, w)
            self.lock(src)
        elif kind == 'subsel':
            if not others:
                raise Skip()
            src = self.pick(others)
            k = self.rand()
            intcols = [c for c in self.settable_cols(t) if c.t in ('int', 'bigint', 'numeric')
                       and c.check is None and not c.fk and not self.is_unique(t, c)]
            if k < 0.4 and intcols and not fail:
                c = self.pick(intcols)
                sets = [(c, '(SELECT count(*) FROM %s s WHERE s.id < %s.id)' % (src.name, t.name))]
                a = self.some_key(t)
                w = 'id BETWEEN %d AND %d' % (a, a + self.ri(5, 60))
            else:
                sc = [c for c in src.cols if c.name != 'id']
                inner = self.pred(self.pick(sc)) if sc else 'true'
                w = 'id IN (SELECT id FROM %s WHERE %s)' % (src.name, inner)
            sql = 'UPDATE %s SET %s WHERE %s' % (t.name, ', '.join('%s = %s' % (c.name, e) for c, e in sets), w)
            self.lock(src)
        else:
            sql = 'UPDATE %s SET %s WHERE %s' % (t.name, ', '.join('%s = %s' % (c.name, e) for c, e in sets),
                                                  self.where_for(ctx, t, kind))
        if self.chance(0.35):
            if single:
                sql += self.returning(t, True)
            else:
                sql = self.wrap(sql + self.returning(t, False), t)
        self.lock(t)
        if not fail:
            self.touch(t)
            for c in nulls:
                c.may_null = True
        self.emit(sql)
        return True

    def op_delete(self, ctx, fail, kind):
        t = self.pick_table(ctx)
        restricted = self.restricted_delete(t)
        if restricted and ctx.in_txn and not fail:
            raise Skip()
        others = [o for o in ctx.tables if o.uid != t.uid]
        removed = None
        if fail:
            cols = [c for c in t.cols if self.bad_value(c) and FAM[c.t] not in ('text',)]
            if restricted and self.chance(0.5):
                sql = 'DELETE FROM %s WHERE id = %d' % (t.name, self.some_key(t))
            elif cols:
                c = self.pick(cols)
                sql = 'DELETE FROM %s WHERE %s = %s' % (t.name, c.name, self.bad_value(c))
            else:
                sql = 'DELETE FROM %s WHERE id = %s' % (t.name, "'one'")
        elif kind in ('key', 'range', 'pred'):
            w = self.where_for(ctx, t, kind)
            sql = 'DELETE FROM %s WHERE %s' % (t.name, w)
            if kind == 'key':
                removed = [int(w.split('= ')[1])]
            elif kind == 'range':
                a, b = w[len('id BETWEEN '):].split(' AND ')
                removed = list(range(int(a), int(b) + 1))
        elif kind == 'using':
            fks = [c for c in t.cols if c.fk and self.objs.get(c.fk[0]) in ctx.tables]
            if fks and self.chance(0.6):
                fc = self.pick(fks)
                p = self.objs[fc.fk[0]]
                pc = [c for c in p.cols if c.name != 'id']
                w = 'p.id = %s.%s' % (t.name, fc.name)
                if pc:
                    w += ' AND ' + self.pred(self.pick(pc), 'p.')
                sql = 'DELETE FROM %s USING %s p WHERE %s' % (t.name, p.name, w)
                self.lock(p)
            else:
                if not others:
                    raise Skip()
                s = self.pick(others)
                sc = [c for c in s.cols if c.name != 'id']
                w = 's.id = %s.id' % t.name
                w += ' AND ' + (self.pred(self.pick(sc), 's.') if sc else 's.id %% 2 = 0')
                sql = 'DELETE FROM %s USING %s s WHERE %s' % (t.name, s.name, w)
                self.lock(s)
        else:
            if not others:
                raise Skip()
            s = self.pick(others)
            sc = [c for c in s.cols if c.name != 'id']
            inner = self.pred(self.pick(sc)) if sc else 'true'
            if self.chance(0.5):
                a = self.some_key(t)
                sql = 'DELETE FROM %s WHERE id BETWEEN %d AND %d AND EXISTS (SELECT 1 FROM %s s WHERE s.id = %s.id AND %s)' % (
                    t.name, a, a + self.ri(10, 200), s.name, t.name, inner)
            else:
                sql = 'DELETE FROM %s WHERE id IN (SELECT id FROM %s WHERE %s)' % (t.name, s.name, inner)
            self.lock(s)
        if self.chance(0.35) and not fail:
            if kind == 'key':
                sql += self.returning(t, True)
            else:
                sql = self.wrap(sql + self.returning(t, False), t)
        self.lock(t)
        if not fail:
            self.touch(t)
            if removed is not None and not restricted:
                for k in removed:
                    t.keys.discard(k)
        self.emit(sql)
        return True

    def op_merge(self, ctx, fail):
        t = self.pick_table(ctx)
        n = self.ri(1, 6)
        if len(t.keys) + n > self.budget(t):
            return self.op_shrink(ctx, t)
        restricted = self.restricted_delete(t)
        if ctx.in_txn and restricted and not fail:
            raise Skip()
        ks = sorted(t.keys)
        ids = []
        for _ in range(n):
            if ks and self.chance(0.5):
                k = self.pick(ks)
                if k not in ids:
                    ids.append(k)
        ids += self.alloc_ids(t, n - len(ids))
        if fail:
            ids.append(ids[0])
        cols = [c for c in self.writable_cols(t) if c.name == 'id' or c.notnull or self.chance(0.6)]
        rows = []
        for k in ids:
            rows.append([self.cell(t, c, k).typed(c) if c.name != 'id' else str(k) for c in cols])
        alias = ', '.join(c.name for c in cols)
        upd = [c for c in cols if c.name != 'id']
        clauses = []
        if upd and self.chance(0.4):
            c = self.pick(upd)
            clauses.append('WHEN MATCHED AND t.%s IS NULL THEN DELETE' % c.name)
        if upd:
            sets = self.sample(upd, self.ri(1, len(upd)))
            clauses.append('WHEN MATCHED THEN UPDATE SET ' + ', '.join('%s = s.%s' % (c.name, c.name) for c in sets))
        else:
            clauses.append('WHEN MATCHED THEN DO NOTHING')
        clauses.append('WHEN NOT MATCHED THEN INSERT (%s) VALUES (%s)' % (alias, ', '.join('s.' + c.name for c in cols)))
        if self.chance(0.25):
            a = self.some_key(t)
            clauses.append('WHEN NOT MATCHED BY SOURCE AND t.id BETWEEN %d AND %d THEN DELETE' % (a, a + self.ri(0, 20)))
        sql = 'MERGE INTO %s t USING (VALUES %s) AS s(%s) ON t.id = s.id %s' % (
            t.name, ', '.join('(' + ', '.join(r) + ')' for r in rows), alias, ' '.join(clauses))
        if self.chance(0.4):
            sql = 'WITH m AS (%s RETURNING merge_action() AS action, t.id) SELECT * FROM m ORDER BY id' % sql
        self.lock(t)
        if not fail:
            self.ensure_parts(t, max(ids))
            self.touch(t)
            t.keys.update(ids)
            for c in cols:
                c.may_null = c.may_null or not c.notnull
            for c in t.cols:
                if c not in cols and c.default is None and not c.dflt_seq and not c.ident and not c.gen:
                    c.may_null = True
        self.emit(sql)
        return True

    def op_copy(self, ctx, fail):
        t = self.pick_table(ctx)
        n = self.ri(1, 60)
        if len(t.keys) + n > self.budget(t):
            return self.op_shrink(ctx, t)
        cols = [c for c in self.writable_cols(t) if c.name == 'id' or not c.fk or self.chance(0.5)]
        cols = [c for c in cols if not (c.fk and c.notnull)]
        ids = self.alloc_ids(t, n)
        rows = []
        for k in ids:
            rows.append([self.cell(t, c, k, copyable=True) for c in cols])
        csv = self.chance(0.25) and not any(v.raw is not None and ('\n' in v.raw or '\r' in v.raw)
                                            for r in rows for v in r)
        if fail:
            i = self.ri(0, len(rows) - 1)
            kind = self.rand()
            bad = [j for j, c in enumerate(cols) if c.name != 'id' and self.bad_value(c)]
            if kind < 0.3:
                rows[i] = rows[i][:-1] if len(rows[i]) > 1 else rows[i] + [V('x', 'x')]
            elif kind < 0.5 or not bad:
                rows[i] = rows[i] + [V('extra', 'extra')]
            else:
                j = self.pick(bad)
                b = self.bad_value(cols[j])
                b = b[1:-1].replace("''", "'") if b.startswith("'") else b
                rows[i][j] = V(b, b)
        lines = []
        for r in rows:
            if csv:
                lines.append(','.join('' if v.null else '"' + v.raw.replace('"', '""') + '"' for v in r))
            else:
                lines.append('\t'.join('\\N' if v.null else copy_esc(v.raw) for v in r))
        sql = 'COPY %s (%s) FROM STDIN' % (t.name, ', '.join(c.name for c in cols))
        if csv:
            sql += ' (FORMAT csv)'
        self.lock(t)
        if not fail:
            self.ensure_parts(t, max(ids))
            self.touch(t)
            t.keys.update(ids)
            for i, c in enumerate(cols):
                if any(r[i].null for r in rows):
                    c.may_null = True
            for c in t.cols:
                if c not in cols and c.default is None and not c.dflt_seq and not c.ident and not c.gen:
                    c.may_null = True
        self.emit_copy(sql, lines)
        return True

    def truncate(self, ctx, ts, cascade):
        affected = []
        todo = list(ts)
        while todo:
            x = todo.pop()
            if x in affected:
                continue
            affected.append(x)
            for o, _ in self.referencing(x):
                if o not in affected:
                    todo.append(o)
        if not cascade and any(o not in ts for o in affected):
            raise Skip()
        if ctx.restricted and any(o not in ctx.tables for o in affected):
            raise Skip()
        sql = 'TRUNCATE %s' % ', '.join(x.name for x in ts)
        if self.chance(0.3):
            sql += ' RESTART IDENTITY'
        if cascade:
            sql += ' CASCADE'
        for o in affected:
            self.touch(o)
            o.keys = set()
        self.emit(sql)
        return True

    def op_truncate(self, ctx, fail):
        t = self.pick_table(ctx)
        refs = [o for o, _ in self.referencing(t) if o.uid != t.uid]
        if fail:
            if not refs:
                raise Skip()
            self.lock(t)
            self.emit('TRUNCATE %s' % t.name)
            return True
        return self.truncate(ctx, [t], cascade=bool(refs) or self.chance(0.2))

    def op_update_view(self, ctx, fail):
        vs = [v for v in ctx.views if v.simple and not v.mat]
        if not vs:
            raise Skip()
        v = self.pick(vs)
        t = self.objs.get(v.bases[0])
        cols = [(o, t.col_by_uid(cu)) for o, tu, cu in v.cols if o != 'id']
        cols = [(o, c) for o, c in cols if c is not None and not c.fk and not c.ident and not c.gen
                and not self.is_unique(t, c)]
        if not cols:
            raise Skip()
        o, c = self.pick(cols)
        if fail:
            val = self.bad_value(c) or 'NULL'
        else:
            val = self.gv(t, c).sql
        sql = 'UPDATE %s SET %s = %s WHERE id = %d' % (v.name, o, val, self.some_key(t))
        if self.chance(0.4):
            sql += ' RETURNING id, %s' % self.disp(c).replace(c.name, o)
        self.lock(v, t)
        if not fail:
            self.touch(t)
            if val == 'NULL':
                c.may_null = True
        self.emit(sql)
        return True

    # -----------------------------------------------------------------------
    # Reads.  Every one has an ORDER BY that settles the order completely
    # (ties broken by a unique key), and bounded output.

    def cols_disp(self, t, p, k):
        cs = [c for c in t.cols if c.name != 'id']
        return [(self.disp(c, p), c) for c in self.sample(cs, k)]

    def read_sql(self, ctx, kind):
        t = self.pick_table(ctx)
        self.lock(t)
        lim = self.ri(3, 20)
        if kind == 'point':
            ds = self.cols_disp(t, '', 4)
            return 'SELECT id%s FROM %s WHERE id = %d' % (''.join(', ' + d for d, _ in ds), t.name, self.some_key(t))
        if kind == 'range':
            ds = self.cols_disp(t, '', 3)
            a = self.some_key(t)
            return 'SELECT id%s FROM %s WHERE id BETWEEN %d AND %d ORDER BY id %s LIMIT %d' % (
                ''.join(', ' + d for d, _ in ds), t.name, a, a + self.ri(5, 200), self.pick(['', 'DESC']), lim)
        if kind == 'pred':
            cs = [c for c in t.cols if c.name != 'id']
            if not cs:
                raise Skip()
            c = self.pick(cs)
            ds = self.cols_disp(t, '', 2)
            okey = self.okey(c)
            return 'SELECT id, %s%s FROM %s WHERE %s ORDER BY %s, id LIMIT %d' % (
                self.disp(c), ''.join(', ' + d for d, _ in ds), t.name, self.pred(c), okey, lim)
        if kind == 'join2':
            return self.join_sql(ctx, t, lim)
        if kind == 'join3':
            return self.join3_sql(ctx, t, lim)
        if kind == 'agg':
            cs = [c for c in t.cols if c.name != 'id']
            if not cs:
                raise Skip()
            g = self.grp(self.pick(cs))
            aggs = ['count(*)'] + [self.agg(c) for c in self.sample(cs, self.ri(1, 3))]
            having = ''
            if self.chance(0.4):
                having = ' HAVING count(*) > %d' % self.ri(0, 3)
            w = ''
            if self.chance(0.4):
                w = ' WHERE ' + self.pred(self.pick(cs))
            return 'SELECT %s AS g, %s FROM %s%s GROUP BY 1%s ORDER BY 1 NULLS FIRST LIMIT %d' % (
                g, ', '.join(aggs), t.name, w, having, lim + 10)
        if kind == 'rollup':
            cs = [c for c in t.cols if c.name != 'id' and FAM[c.t] in ('bool', 'enum', 'int', 'text', 'jsonb')]
            if len(cs) < 2:
                raise Skip()
            c1, c2 = self.sample(cs, 2)
            g1, g2 = self.grp(c1), self.grp(c2)
            how = self.pick(['ROLLUP', 'CUBE'])
            return ('SELECT %s AS g1, %s AS g2, grouping(%s, %s) AS gr, count(*) FROM %s GROUP BY %s ((%s), (%s)) '
                    'ORDER BY 3, 1 NULLS FIRST, 2 NULLS FIRST LIMIT %d') % (
                g1, g2, g1, g2, t.name, how, g1, g2, lim + 10)
        if kind == 'window':
            cs = [c for c in t.cols if c.name != 'id']
            if not cs:
                raise Skip()
            c = self.pick(cs)
            g = self.grp(self.pick(cs))
            nums = [x for x in cs if FAM[x.t] in ('int', 'num')]
            ws = ['row_number() OVER (PARTITION BY %s ORDER BY %s, id)' % (g, self.okey(c)),
                  'rank() OVER (ORDER BY %s)' % self.okey(c),
                  'lag(%s) OVER (ORDER BY id)' % self.disp(c),
                  'first_value(id) OVER (PARTITION BY %s ORDER BY id)' % g,
                  'count(*) OVER (PARTITION BY %s)' % g,
                  'ntile(3) OVER (ORDER BY id)',
                  'dense_rank() OVER (ORDER BY %s)' % g,
                  'percent_rank() OVER (ORDER BY %s, id)' % self.okey(c)]
            if nums:
                x = self.pick(nums)
                ws.append('sum(%s) OVER (ORDER BY id ROWS BETWEEN 2 PRECEDING AND CURRENT ROW)' % x.name)
                ws.append('avg(%s) OVER (PARTITION BY %s)' % (x.name, g))
            a = self.some_key(t)
            return 'SELECT id, %s FROM %s WHERE id BETWEEN %d AND %d ORDER BY id LIMIT %d' % (
                ', '.join(self.sample(ws, self.ri(2, 4))), t.name, a - 50, a + 150, lim)
        if kind == 'setop':
            s = self.pick(ctx.tables)
            self.lock(s)
            op = self.pick(['UNION', 'UNION ALL', 'INTERSECT', 'EXCEPT', 'EXCEPT ALL'])
            common = [(c, x) for c in t.cols if c.name != 'id' for x in s.cols
                      if x.name != 'id' and x.t == c.t and c.t not in ('jsonb',)]
            if common and self.chance(0.5):
                c, x = self.pick(common)
                e = self.disp(c)
                return '(SELECT %s FROM %s) %s (SELECT %s FROM %s) ORDER BY 1 NULLS FIRST LIMIT %d' % (
                    e, t.name, op, e.replace(c.name, x.name, 1), s.name, lim)
            a = self.some_key(t)
            return ('SELECT id FROM %s WHERE id BETWEEN %d AND %d %s SELECT id FROM %s WHERE id %% 2 = 0 '
                    'ORDER BY 1 LIMIT %d') % (t.name, a, a + 100, op, s.name, lim)
        if kind == 'exists':
            s = self.pick(ctx.tables)
            self.lock(s)
            fks = [c for c in s.cols if c.fk and c.fk[0] == t.uid]
            neg = self.pick(['', 'NOT '])
            if fks:
                c = self.pick(fks)
                return 'SELECT id FROM %s a WHERE %sEXISTS (SELECT 1 FROM %s b WHERE b.%s = a.id) ORDER BY id LIMIT %d' % (
                    t.name, neg, s.name, c.name, lim)
            sc = [c for c in s.cols if c.name != 'id']
            inner = self.pred(self.pick(sc), 'b.') if sc else 'true'
            if self.chance(0.5):
                return 'SELECT id FROM %s a WHERE id %sIN (SELECT b.id FROM %s b WHERE %s) ORDER BY id LIMIT %d' % (
                    t.name, neg, s.name, inner, lim)
            return 'SELECT count(*) FROM %s a WHERE %sEXISTS (SELECT 1 FROM %s b WHERE b.id = a.id AND %s)' % (
                t.name, neg, s.name, inner)
        if kind == 'distinct':
            cs = [c for c in t.cols if c.name != 'id']
            if not cs:
                raise Skip()
            c = self.pick(cs)
            k = self.rand()
            if k < 0.4:
                g = self.grp(c)
                return 'SELECT DISTINCT %s AS g FROM %s ORDER BY 1 NULLS FIRST LIMIT %d' % (g, t.name, lim)
            if k < 0.7:
                g = self.grp(c)
                return 'SELECT DISTINCT ON (%s) %s AS g, id FROM %s ORDER BY %s NULLS FIRST, id DESC LIMIT %d' % (
                    g, g, t.name, g, lim)
            return 'SELECT count(DISTINCT %s), count(%s), count(*) FROM %s' % (self.okey(c), c.name, t.name)
        if kind == 'offset':
            cs = [c for c in t.cols if c.name != 'id']
            if cs and self.chance(0.4):
                c = self.pick(cs)
                o = self.okey(c)
                return ('SELECT * FROM (SELECT id, %s AS v FROM %s ORDER BY %s FETCH FIRST %d ROWS WITH TIES) x '
                        'ORDER BY v, id') % (o, t.name, o, self.ri(1, 5))
            return 'SELECT id FROM %s ORDER BY id DESC LIMIT %d OFFSET %d' % (t.name, lim, self.ri(0, 50))
        if kind == 'cte':
            k = self.rand()
            if k < 0.5:
                cs = [c for c in t.cols if c.name != 'id']
                w = self.pred(self.pick(cs)) if cs else 'true'
                return ('WITH x AS %sMATERIALIZED (SELECT id FROM %s WHERE %s), y AS (SELECT id %% 10 AS b, count(*) AS n '
                        'FROM x GROUP BY 1) SELECT b, n FROM y ORDER BY b LIMIT %d') % (
                    self.pick(['', 'NOT ']), t.name, w, lim)
            return ('WITH RECURSIVE r(n, id) AS (SELECT 1, min(id) FROM %s UNION ALL '
                    'SELECT n + 1, (SELECT min(id) FROM %s WHERE id > r.id + %d) FROM r WHERE r.id IS NOT NULL AND n < %d) '
                    'SELECT n, id FROM r ORDER BY n') % (t.name, t.name, self.ri(0, 30), self.ri(3, 12))
        if kind == 'checksum':
            if self.chance(0.7):
                return 'SELECT count(*), sum(hashtext(t::text)), min(id), max(id) FROM %s t' % t.name
            return "SELECT md5(string_agg(t::text, '|' ORDER BY id)) FROM %s t" % t.name
        if kind == 'parts':
            if t.kind == 'plain':
                raise Skip()
            return 'SELECT tableoid::regclass AS part, count(*), min(id), max(id) FROM %s GROUP BY 1 ORDER BY 1' % t.name
        raise AssertionError(kind)

    def okey(self, c):
        """An ordering key for c (any of our types sorts)."""
        if FAM[c.t] in ('text', 'bytea'):
            return 'md5(%s::text)' % c.name if self.chance(0.2) else c.name
        return c.name

    def join_sql(self, ctx, t, lim):
        fks = [(c, self.objs[c.fk[0]]) for c in t.cols if c.fk and self.objs.get(c.fk[0]) in ctx.tables]
        if fks and self.chance(0.7):
            c, p = self.pick(fks)
            self.lock(p)
            how = self.pick(['JOIN', 'LEFT JOIN'])
            pd = self.cols_disp(p, 'b.', 2)
            ad = self.cols_disp(t, 'a.', 2)
            return 'SELECT a.id, b.id%s FROM %s a %s %s b ON b.id = a.%s ORDER BY a.id LIMIT %d' % (
                ''.join(', ' + d for d, _ in ad + pd), t.name, how, p.name, c.name, lim)
        s = self.pick(ctx.tables)
        self.lock(s)
        how = self.pick(['JOIN', 'LEFT JOIN', 'FULL JOIN', 'RIGHT JOIN'])
        common = [(c, x) for c in t.cols if c.name != 'id' for x in s.cols
                  if x.name != 'id' and x.t == c.t and FAM[c.t] in ('int', 'bool', 'enum', 'text', 'date')]
        if common and self.chance(0.4):
            c, x = self.pick(common)
            on = 'b.%s = a.%s' % (x.name, c.name)
            how = self.pick(['JOIN', 'LEFT JOIN'])
        else:
            on = 'b.id = a.id'
        a = self.some_key(t)
        return ('SELECT a.id AS a_id, b.id AS b_id FROM %s a %s %s b ON %s '
                'WHERE coalesce(a.id, b.id) BETWEEN %d AND %d ORDER BY a.id NULLS LAST, b.id NULLS LAST LIMIT %d') % (
            t.name, how, s.name, on, a - 20, a + 200, lim)

    def join3_sql(self, ctx, t, lim):
        s = self.pick(ctx.tables)
        u = self.pick(ctx.tables)
        self.lock(s, u)
        cs = [c for c in u.cols if c.name != 'id']
        w = (' AND ' + self.pred(self.pick(cs), 'c.')) if cs else ''
        if self.chance(0.5):
            return ('SELECT a.id, b.id, c.id FROM %s a JOIN %s b ON b.id = a.id JOIN %s c ON c.id = b.id%s '
                    'ORDER BY a.id LIMIT %d') % (t.name, s.name, u.name, w, lim)
        return ('SELECT count(*), count(b.id), count(c.id) FROM %s a LEFT JOIN %s b ON b.id = a.id '
                'LEFT JOIN %s c ON c.id = a.id + 1%s') % (t.name, s.name, u.name, w)

    def op_read(self, ctx, fail, kind):
        if fail:
            return False
        self.emit(self.read_sql(ctx, kind))
        return True

    def op_read_view(self, ctx, fail):
        if not ctx.views:
            raise Skip()
        v = self.pick(ctx.views)
        self.lock(v)
        lim = self.ri(3, 20)
        if v.mat:
            if not v.populated:
                if fail:
                    self.emit('SELECT * FROM %s' % v.name)
                    return True
                raise Skip()
            if fail:
                return False
            self.emit('SELECT %s FROM %s ORDER BY 1 NULLS FIRST LIMIT %d' % (', '.join(v.agg), v.name, lim))
            return True
        if fail:
            return False
        out = []
        for o, tu, cu in v.cols:
            if o == 'id':
                continue
            t = self.objs.get(tu)
            c = t.col_by_uid(cu) if t else None
            if c is None:
                continue
            out.append(self.disp(c).replace(c.name, o, 1))
        k = self.rand()
        if k < 0.6:
            self.emit('SELECT id%s FROM %s ORDER BY id LIMIT %d' % (''.join(', ' + d for d in out[:3]), v.name, lim))
        else:
            self.emit('SELECT count(*), sum(hashtext(v::text)) FROM %s v' % v.name)
        return True

    def op_explain(self, ctx, fail):
        if fail:
            return False
        kind = self.pick(['point', 'range', 'pred', 'join2', 'join3', 'agg', 'window', 'exists', 'distinct', 'cte',
                          'setop'])
        sql = self.read_sql(ctx, kind)
        opt = self.pick(['', '', '(COSTS ON) ', '(VERBOSE) ', '(FORMAT JSON) ', '(COSTS ON, SETTINGS) '])
        self.emit('EXPLAIN %s%s' % (opt, sql))
        return True

    def op_seq_read(self, ctx, fail):
        seqs = [s for s in self.seqs() if s.uid not in ctx.excluded]
        if not seqs:
            raise Skip()
        s = self.pick(seqs)
        sess = ctx.sess
        if fail:
            if s.uid in sess.seqs_used:
                raise Skip()
            self.emit("SELECT currval('%s')" % s.name)
            return True
        k = self.rand()
        if k < 0.5:
            self.emit("SELECT nextval('%s'), nextval('%s')" % (s.name, s.name))
            sess.seqs_used.add(s.uid)
            sess.lastval = True
        elif k < 0.7 and s.uid in sess.seqs_used:
            self.emit("SELECT currval('%s')" % s.name)
        elif k < 0.8 and sess.lastval:
            self.emit('SELECT lastval()')
        elif ctx.ddl_ok:
            self.lock(s)
            self.emit("SELECT setval('%s', %d, %s)" % (s.name, self.ri(1, 40), self.pick(['true', 'false'])))
        else:
            raise Skip()
        return True

    # -----------------------------------------------------------------------
    # Schema changes

    def new_col(self, t, allow_fk=True):
        ty = self.wpick(TYPE_WEIGHTS)
        c = Col(self.newuid(), self.name('c'), ty, self.pick([5, 12, 40, 255]) if ty == 'varchar' else None)
        parts = [c.name, c.sqltype()]
        if self.chance(0.12) and ty in CHECK_KINDS:
            kind = self.pick(CHECK_KINDS[ty])
            param = {'ge': self.pick([0, -100]), 'maxlen': self.pick([8, 30, 200])}.get(kind)
            c.check = (kind, param, self.name('k'))
        if self.chance(0.2):
            c.notnull = True
            if self.chance(0.7) or t is None:
                c.default = self.gv(None, c, copyable=True, nonull=True).sql
        elif self.chance(0.15):
            v = self.gv(None, c, copyable=True)
            if not v.null:
                c.default = v.sql
        if c.notnull:
            parts.append('NOT NULL')
        if c.default is not None:
            parts.append('DEFAULT ' + c.default)
        if c.check:
            parts.append('CONSTRAINT %s CHECK (%s)' % (c.check[2], self.check_sql(c)))
        return c, ' '.join(parts)

    def check_sql(self, c, kind=None, param=None):
        if kind is None:
            kind, param, _ = c.check
        n = c.name
        if kind == 'ge':
            return '%s >= %d' % (n, param)
        if kind == 'maxlen':
            return 'length(%s) <= %d' % (n, param)
        if kind == 'nonempty':
            return "%s <> ''" % n
        if kind == 'dge':
            return "%s >= '1900-01-01'" % n
        if kind == 'jcont':
            return "jsonb_typeof(%s) IN ('object', 'array')" % n
        if kind == 'card':
            return 'cardinality(%s) <= 8' % n
        raise AssertionError(kind)

    def fk_col(self, parents):
        p = self.pick(parents)
        c = Col(self.newuid(), self.name('c'), self.pick(['int', 'int', 'bigint']))
        action = self.wpick([('CASCADE', 5), ('SET NULL', 2.5), ('NO ACTION', 1.5), ('RESTRICT', 1)])
        c.fk = (p.uid, action, self.name('k'))
        return c, '%s %s CONSTRAINT %s REFERENCES %s ON DELETE %s' % (c.name, c.sqltype(), c.fk[2], p.name, action)

    def op_create_table(self, ctx, fail, kind=None):
        if not ctx.ddl_ok:
            raise Skip()
        if fail:
            if not ctx.tables:
                raise Skip()
            t = self.pick(ctx.tables)
            self.emit(self.pick(['CREATE TABLE %s (id int PRIMARY KEY)' % t.name,
                                 'CREATE TABLE %s (id int PRIMARY KEY, x nosuchtype)' % self.name('t'),
                                 'CREATE TABLE %s (id int PRIMARY KEY, c mood DEFAULT \'nope\')' % self.name('t'),
                                 'CREATE TABLE %s (id int PRIMARY KEY, p int REFERENCES %s (c_missing))' % (
                                     self.name('t'), t.name)]))
            return True
        if kind is None:
            kind = self.wpick([('plain', 5), ('range', 1), ('hash', 0.5), ('like', 1.2), ('as', 1.2)])
        if kind in ('like', 'as') and not ctx.tables:
            kind = 'plain'
        t = Table(self.newuid(), self.name('t'))
        if kind == 'like':
            return self.create_like(ctx, t)
        if kind == 'as':
            return self.create_as(ctx, t)
        idc = Col(self.newuid(), 'id', 'int')
        idc.notnull = True
        idc.may_null = False
        t.cols.append(idc)
        defs = ['id int' + (' PRIMARY KEY' if kind == 'plain' else ' NOT NULL')]
        for _ in range(self.ri(2, 6)):
            c, d = self.new_col(None)
            if c.default is None and c.notnull:
                c.notnull = False
                d = d.replace(' NOT NULL', '')
            t.cols.append(c)
            defs.append(d)
        parents = [p for p in ctx.tables]
        if parents and self.chance(0.6):
            c, d = self.fk_col(parents)
            t.cols.append(c)
            defs.append(d)
        if kind == 'plain' and self.chance(0.2):
            c = Col(self.newuid(), self.name('c'), 'bigint')
            c.ident = True
            c.notnull = True
            c.may_null = False
            t.cols.append(c)
            defs.append('%s bigint GENERATED ALWAYS AS IDENTITY' % c.name)
        if self.chance(0.2):
            c = Col(self.newuid(), self.name('c'), 'int')
            c.gen = self.pick(['STORED', 'VIRTUAL'])
            c.may_null = False
            t.cols.append(c)
            defs.append('%s int GENERATED ALWAYS AS (id %% %d) %s' % (c.name, self.ri(3, 11), c.gen))
        if kind != 'plain':
            defs.append('PRIMARY KEY (id)')
        t.pk_name = '%s_pkey' % t.name
        t.indexes.append(Index(t.pk_name, 'btree', [idc.uid], [idc.uid], unique=True, constraint=True))
        for c in t.cols:
            if c.check and False:
                pass
        sql = 'CREATE TABLE %s (\n    %s\n)' % (t.name, ',\n    '.join(defs))
        if kind == 'range':
            sql += ' PARTITION BY RANGE (id)'
            t.kind = 'range'
        elif kind == 'hash':
            sql += ' PARTITION BY HASH (id)'
            t.kind = 'hash'
        self.create(t)
        for c in t.cols:
            if c.fk:
                self.lock(self.objs.get(c.fk[0]))
        self.emit(sql)
        if kind == 'range':
            t.pctr += 1
            pn = '%s_p%d' % (t.name, t.pctr)
            self.emit('CREATE TABLE %s PARTITION OF %s FOR VALUES FROM (MINVALUE) TO (%d)' % (pn, t.name, PART_WIDTH))
            t.parts.append([pn, None, PART_WIDTH])
        elif kind == 'hash':
            m = self.ri(2, 4)
            for r in range(m):
                t.pctr += 1
                pn = '%s_p%d' % (t.name, t.pctr)
                self.emit('CREATE TABLE %s PARTITION OF %s FOR VALUES WITH (MODULUS %d, REMAINDER %d)' % (pn, t.name, m, r))
                t.hparts.append(pn)
        return True

    def create_like(self, ctx, t):
        s = self.pick(ctx.tables)
        self.lock(s)
        opts = []
        inc_def = self.chance(0.7)
        inc_con = self.chance(0.6)
        inc_idx = self.chance(0.4)
        inc_ident = self.chance(0.5)
        inc_gen = self.chance(0.5)
        if inc_def:
            opts.append('INCLUDING DEFAULTS')
        if inc_con:
            opts.append('INCLUDING CONSTRAINTS')
        if inc_idx:
            opts.append('INCLUDING INDEXES')
        if inc_ident:
            opts.append('INCLUDING IDENTITY')
        if inc_gen:
            opts.append('INCLUDING GENERATED')
        umap = {}
        for c in s.cols:
            n = copy.deepcopy(c)
            n.uid = self.newuid()
            umap[c.uid] = n.uid
            n.fk = None
            if not inc_def:
                n.default = None
                n.dflt_seq = None
            if not inc_con:
                n.check = None
            if n.ident and not inc_ident:
                n.ident = False
            if n.gen and not inc_gen:
                n.gen = False
                n.notnull = False
                n.may_null = True
            if n.check and s.kind == 'plain' and False:
                pass
            t.cols.append(n)
        if inc_idx:
            for ix in s.indexes:
                nx = Index(None, ix.kind, [umap[u] for u in ix.cols], [umap[u] for u in ix.deps],
                           ix.unique, ix.plain, False, ix.partial)
                if ix.name == s.pk_name:
                    nx.name = '%s_pkey' % t.name
                    nx.constraint = True
                t.indexes.append(nx)
            t.pk_name = '%s_pkey' % t.name
        self.create(t)
        self.emit('CREATE TABLE %s (LIKE %s%s)' % (t.name, s.name, ''.join(' ' + o for o in opts)))
        if not inc_idx:
            t.pk_name = '%s_pkey' % t.name
            t.indexes.append(Index(t.pk_name, 'btree', [t.cols[0].uid], [t.cols[0].uid], unique=True, constraint=True))
            self.emit('ALTER TABLE %s ADD PRIMARY KEY (id)' % t.name)
        return True

    def create_as(self, ctx, t):
        s = self.pick(ctx.tables)
        self.lock(s)
        cs = [c for c in s.cols if c.name != 'id']
        pick = self.sample(cs, self.ri(1, min(4, max(1, len(cs))))) if cs else []
        idc = Col(self.newuid(), 'id', 'int')
        idc.notnull = True
        idc.may_null = False
        t.cols.append(idc)
        for c in pick:
            n = Col(self.newuid(), c.name, c.t, c.n)
            n.may_null = c.may_null or bool(c.gen)
            n.long = c.long
            t.cols.append(n)
        ks = sorted(s.keys)
        if ks:
            i = self.ri(0, len(ks) - 1)
            j = min(len(ks) - 1, i + self.ri(0, 300))
            a, b = ks[i], ks[j]
        else:
            a, b = 1, 100
        nodata = self.chance(0.15)
        sql = 'CREATE TABLE %s AS SELECT id%s FROM %s WHERE id BETWEEN %d AND %d' % (
            t.name, ''.join(', ' + c.name for c in pick), s.name, a, b)
        if nodata:
            sql += ' WITH NO DATA'
        else:
            t.keys = set(k for k in ks if a <= k <= b)
        t.next_id = max(s.next_id, b + 1)
        t.pk_name = '%s_pkey' % t.name
        t.indexes.append(Index(t.pk_name, 'btree', [idc.uid], [idc.uid], unique=True, constraint=True))
        self.create(t)
        self.emit(sql)
        self.emit('ALTER TABLE %s ADD PRIMARY KEY (id)' % t.name)
        return True

    def op_drop_table(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        if fail:
            if self.dropped_tables and self.chance(0.4) and not ctx.restricted:
                n = self.pick(self.dropped_tables)
                if any(o.name == n for o in self.objs.values()):
                    raise Skip()
                self.emit('DROP TABLE %s' % n)
                return True
            cands = [t for t in ctx.tables if [o for o, _ in self.referencing(t) if o.uid != t.uid] or self.view_deps(t)]
            if not cands:
                raise Skip()
            t = self.pick(cands)
            self.lock(t)
            self.emit('DROP TABLE %s%s' % (t.name, self.pick(['', ' RESTRICT'])))
            return True
        if len(self.tables()) <= 6:
            raise Skip()
        t = self.pick(ctx.tables)
        refs = [(o, c) for o, c in self.referencing(t) if o.uid != t.uid]
        vdeps = self.view_deps(t)
        cascade = bool(refs or vdeps)
        if ctx.restricted:
            raise Skip()
        for o, c in refs:
            self.touch(o)
            c2 = o.col_by_uid(c.uid)
            c2.fk = None
        for v in vdeps:
            self.drop(v)
        self.drop(t)
        self.dropped_tables.append(t.name)
        self.emit('DROP TABLE %s%s' % (t.name, ' CASCADE' if cascade else self.pick(['', ' RESTRICT'])))
        return True

    def op_rename_table(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        t = self.pick_table(ctx)
        if fail:
            others = [o for o in self.tables() if o is not t]
            if not others:
                raise Skip()
            self.lock(t)
            self.emit('ALTER TABLE %s RENAME TO %s' % (t.name, self.pick(others).name))
            return True
        new = self.name('t')
        self.touch(t)
        self.dropped_tables.append(t.name)
        self.emit('ALTER TABLE %s RENAME TO %s' % (t.name, new))
        t.name = new
        return True

    def op_add_column(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        t = self.pick_table(ctx)
        if fail:
            cs = [c for c in t.cols]
            k = self.rand()
            self.lock(t)
            if k < 0.4:
                self.emit('ALTER TABLE %s ADD COLUMN %s int' % (t.name, self.pick(cs).name))
            elif k < 0.7 and t.keys:
                self.emit('ALTER TABLE %s ADD COLUMN %s int NOT NULL' % (t.name, self.name('c')))
            else:
                self.emit("ALTER TABLE %s ADD COLUMN %s int DEFAULT 'abc'" % (t.name, self.name('c')))
            return True
        k = self.rand()
        if k < 0.12 and t.kind == 'plain' and not any(c.ident for c in t.cols):
            c = Col(self.newuid(), self.name('c'), 'bigint')
            c.ident = True
            c.notnull = True
            c.may_null = False
            d = '%s bigint GENERATED %s AS IDENTITY' % (c.name, 'ALWAYS')
        elif k < 0.2:
            c = Col(self.newuid(), self.name('c'), 'int')
            c.gen = self.pick(['STORED', 'VIRTUAL'])
            c.may_null = False
            d = '%s int GENERATED ALWAYS AS (id %% %d) %s' % (c.name, self.ri(3, 11), c.gen)
        elif k < 0.32 and [p for p in ctx.tables]:
            c, d = self.fk_col([p for p in ctx.tables])
            self.lock(self.objs[c.fk[0]])
        elif k < 0.4:
            c = Col(self.newuid(), self.name('c'), self.pick(['int', 'text', 'uuid', 'bigint']))
            d = '%s %s CONSTRAINT %s UNIQUE' % (c.name, c.sqltype(), self.name('k'))
            ix = Index(d.split()[-2], 'btree', [c.uid], [c.uid], unique=True, constraint=True)
            if t.kind != 'plain':
                raise Skip()
            t2 = t
            self.touch(t2)
            t.indexes.append(ix)
        else:
            c, d = self.new_col(t)
            if c.notnull and c.default is None:
                c.notnull = False
                d = d.replace(' NOT NULL', '')
            c.may_null = c.default is None
        self.touch(t)
        t.cols.append(c)
        if self.chance(0.3):
            d = 'IF NOT EXISTS ' + d
        self.emit('ALTER TABLE %s ADD COLUMN %s' % (t.name, d))
        return True

    def col_blockers(self, t, c):
        """Whether c is used by something that ALTER TYPE cannot carry along."""
        if c.name == 'id' or c.ident or c.gen or self.view_deps(t, c):
            return True
        for ix in t.indexes:
            if c.uid in ix.deps and (not ix.plain or ix.partial):
                return True
        return False

    def op_drop_column(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        t = self.pick_table(ctx)
        if fail:
            self.lock(t)
            k = self.rand()
            vd = [c for c in t.cols if c.name != 'id' and self.view_deps(t, c)]
            if vd and k < 0.4:
                self.emit('ALTER TABLE %s DROP COLUMN %s' % (t.name, self.pick(vd).name))
            elif k < 0.6 and ([o for o, _ in self.referencing(t) if o.uid != t.uid] or self.view_deps(t)):
                # Dropping the key column works unless something depends on it.
                self.emit('ALTER TABLE %s DROP COLUMN id' % t.name)
            else:
                gone = [n for tu, n in self.dropped_cols if tu == t.uid and t.col(n) is None]
                self.emit('ALTER TABLE %s DROP COLUMN %s' % (t.name, self.pick(gone) if gone else 'no_such_column'))
            return True
        cs = [c for c in t.cols if c.name != 'id']
        if not cs:
            raise Skip()
        c = self.pick(cs)
        vd = self.view_deps(t, c)
        if vd and ctx.restricted:
            raise Skip()
        if any(c.fk is None and False for _ in [0]):
            pass
        for v in vd:
            self.drop(v)
        self.touch(t)
        self.drop_col_model(t, c)
        self.emit('ALTER TABLE %s DROP COLUMN %s%s' % (t.name, c.name, ' CASCADE' if vd else ''))
        return True

    def drop_col_model(self, t, c):
        t.cols.remove(c)
        t.indexes = [ix for ix in t.indexes if c.uid not in ix.deps]
        if t.clustered and not any(ix.name == t.clustered for ix in t.indexes):
            t.clustered = None
        self.dropped_cols.append((t.uid, c.name))

    def op_rename_column(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        t = self.pick_table(ctx)
        cs = [c for c in t.cols if c.name != 'id']
        if not cs:
            raise Skip()
        c = self.pick(cs)
        self.lock(t)
        if fail:
            other = self.pick(t.cols)
            self.emit('ALTER TABLE %s RENAME COLUMN %s TO %s' % (t.name, c.name, other.name))
            return True
        # Views keep the old name as their own column name; the model's view
        # columns carry their output names, so nothing to do there.
        new = self.name('c')
        self.touch(t)
        self.dropped_cols.append((t.uid, c.name))
        self.emit('ALTER TABLE %s RENAME %s TO %s' % (t.name, c.name, new))
        c.name = new
        return True

    def op_alter_type(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        t = self.pick_table(ctx)
        if fail:
            self.lock(t)
            vd = [c for c in t.cols if c.name != 'id' and self.view_deps(t, c)]
            if vd and self.chance(0.5):
                c = self.pick(vd)
                self.emit('ALTER TABLE %s ALTER COLUMN %s TYPE text' % (t.name, c.name))
                return True
            cs = [c for c in t.cols if c.t in ('jsonb', 'date', 'uuid', 'bool', 'intarr')]
            if not cs:
                raise Skip()
            c = self.pick(cs)
            self.emit('ALTER TABLE %s ALTER COLUMN %s TYPE int' % (t.name, c.name))
            return True
        cands = []
        for c in t.cols:
            if self.col_blockers(t, c):
                continue
            if c.fk and c.t != 'int':
                continue
            uniq = self.is_unique(t, c)
            for new, using, inj in TRANS.get(c.t, []):
                if c.fk and new != 'bigint':
                    continue
                if uniq and (not inj or new not in UNIQ_OK):
                    continue
                if c.check and c.check[0] not in CHECK_KINDS.get(new, []):
                    continue
                if new == 'varchar' and c.check:
                    continue
                ok = True
                for ix in t.indexes:
                    if c.uid in ix.deps:
                        if ix.kind == 'brin' and new not in BRIN_OK:
                            ok = False
                        if ix.kind == 'gin' and new not in GIN_OK:
                            ok = False
                if ok:
                    cands.append((c, new, using))
        if not cands:
            raise Skip()
        c, new, using = self.pick(cands)
        n = self.pick([8, 20, 60]) if new == 'varchar' else None
        tmp = Col(0, 'x', new, n)
        parts = []
        if c.default is not None or c.dflt_seq:
            parts.append('ALTER COLUMN %s DROP DEFAULT' % c.name)
        a = 'ALTER COLUMN %s TYPE %s' % (c.name, tmp.sqltype())
        if using:
            a += ' USING ' + using.format(c=c.name, n=n)
        parts.append(a)
        self.touch(t)
        c.default = None
        c.dflt_seq = None
        c.t = new
        c.n = n
        self.emit('ALTER TABLE %s %s' % (t.name, ', '.join(parts)))
        return True

    def op_set_default(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        t = self.pick_table(ctx)
        cs = [c for c in self.settable_cols(t) if not c.fk]
        if not cs:
            raise Skip()
        c = self.pick(cs)
        self.lock(t)
        if fail:
            b = self.bad_value(c)
            if not b:
                raise Skip()
            self.emit('ALTER TABLE %s ALTER COLUMN %s SET DEFAULT %s' % (t.name, c.name, b))
            return True
        seqs = self.seqs()
        self.touch(t)
        if c.t in ('int', 'bigint') and seqs and self.chance(0.4) and not self.is_unique(t, c) and c.check is None:
            s = self.pick(seqs)
            self.lock(s)
            c.default = None
            c.dflt_seq = s.uid
            self.emit("ALTER TABLE %s ALTER COLUMN %s SET DEFAULT nextval('%s')" % (t.name, c.name, s.name))
            return True
        if self.is_unique(t, c):
            raise Skip()
        v = self.gv(t, c, copyable=True, nonull=True)
        c.default = v.sql
        c.dflt_seq = None
        self.emit('ALTER TABLE %s ALTER COLUMN %s SET DEFAULT %s' % (t.name, c.name, v.sql))
        return True

    def op_drop_default(self, ctx, fail):
        if not ctx.ddl_ok or fail:
            return False
        t = self.pick_table(ctx)
        cs = [c for c in t.cols if c.default is not None or c.dflt_seq]
        if not cs:
            raise Skip()
        c = self.pick(cs)
        self.touch(t)
        c.default = None
        c.dflt_seq = None
        self.emit('ALTER TABLE %s ALTER COLUMN %s DROP DEFAULT' % (t.name, c.name))
        return True

    def op_set_not_null(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        t = self.pick_table(ctx)
        cs = [c for c in self.settable_cols(t) if not c.notnull and not c.fk and not self.is_unique(t, c)]
        if not cs:
            raise Skip()
        c = self.pick(cs)
        self.lock(t)
        if fail:
            if not t.keys:
                raise Skip()
            self.emit('UPDATE %s SET %s = NULL WHERE id = %d' % (t.name, c.name, self.pick(sorted(t.keys))))
            self.emit('ALTER TABLE %s ALTER COLUMN %s SET NOT NULL' % (t.name, c.name))
            c.may_null = True
            return True
        self.touch(t)
        if c.may_null:
            v = self.gv(t, c, nonull=True)
            self.emit('UPDATE %s SET %s = %s WHERE %s IS NULL' % (t.name, c.name, v.sql, c.name))
        c.notnull = True
        c.may_null = False
        self.emit('ALTER TABLE %s ALTER COLUMN %s SET NOT NULL' % (t.name, c.name))
        return True

    def op_drop_not_null(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        t = self.pick_table(ctx)
        if fail:
            self.lock(t)
            self.emit('ALTER TABLE %s ALTER COLUMN id DROP NOT NULL' % t.name)
            return True
        cs = [c for c in self.settable_cols(t) if c.notnull]
        if not cs:
            raise Skip()
        c = self.pick(cs)
        self.touch(t)
        c.notnull = False
        self.emit('ALTER TABLE %s ALTER COLUMN %s DROP NOT NULL' % (t.name, c.name))
        return True

    def op_add_check(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        t = self.pick_table(ctx)
        cs = [c for c in self.settable_cols(t) if c.check is None and c.t in CHECK_KINDS
              and not self.is_unique(t, c) and not c.fk and not self.view_deps(t, c)]
        if not cs:
            raise Skip()
        c = self.pick(cs)
        kind = self.pick(CHECK_KINDS[c.t])
        param = {'ge': self.pick([0, -100]), 'maxlen': self.pick([8, 30, 200])}.get(kind)
        name = self.name('k')
        self.lock(t)
        if fail:
            if not t.keys:
                raise Skip()
            v = None
            tmp = copy.copy(c)
            tmp.notnull = False
            tmp.check = (kind, param, name)
            v = self.violating(t, tmp)
            if v is None or v == 'NULL':
                raise Skip()
            self.emit('UPDATE %s SET %s = %s WHERE id = %d' % (t.name, c.name, v, self.pick(sorted(t.keys))))
            self.emit('ALTER TABLE %s ADD CONSTRAINT %s CHECK (%s)' % (t.name, name, self.check_sql(c, kind, param)))
            return True
        mode = self.rand()
        if ctx.in_txn and mode >= 0.8:
            mode = 0.1
        self.touch(t)
        if mode < 0.5:
            pr = param if param is not None else 0
            fix = {'ge': ('%s = %d' % (c.name, pr), '%s < %d' % (c.name, pr)),
                   'maxlen': ('%s = left(%s, %d)' % (c.name, c.name, pr), 'length(%s) > %d' % (c.name, pr)),
                   'nonempty': ("%s = 'x'" % c.name, "%s = ''" % c.name),
                   'dge': ("%s = '1900-01-01'" % c.name, "%s < '1900-01-01'" % c.name),
                   'jcont': ('%s = jsonb_build_array(%s)' % (c.name, c.name),
                             "jsonb_typeof(%s) NOT IN ('object', 'array')" % c.name),
                   'card': ('%s = %s[1:8]' % (c.name, c.name), 'cardinality(%s) > 8' % c.name)}[kind]
            self.emit('UPDATE %s SET %s WHERE %s' % (t.name, fix[0], fix[1]))
            self.emit('ALTER TABLE %s ADD CONSTRAINT %s CHECK (%s)' % (t.name, name, self.check_sql(c, kind, param)))
        elif mode < 0.8:
            self.emit('ALTER TABLE %s ADD CONSTRAINT %s CHECK (%s) NOT VALID' % (t.name, name, self.check_sql(c, kind, param)))
        else:
            self.emit('ALTER TABLE %s ADD CONSTRAINT %s CHECK (%s)' % (t.name, name, self.check_sql(c, kind, param)))
        c.check = (kind, param, name)
        return True

    def op_validate(self, ctx, fail):
        if not ctx.ddl_ok or ctx.in_txn:
            raise Skip()
        t = self.pick_table(ctx)
        cs = [c for c in t.cols if c.check or c.fk]
        if not cs:
            raise Skip()
        c = self.pick(cs)
        name = c.check[2] if c.check and (not c.fk or self.chance(0.5)) else c.fk[2]
        self.lock(t)
        self.emit('ALTER TABLE %s VALIDATE CONSTRAINT %s' % (t.name, name))
        return True

    def op_drop_constraint(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        t = self.pick_table(ctx)
        self.lock(t)
        if fail:
            if t.pk_name and self.referencing(t):
                self.emit('ALTER TABLE %s DROP CONSTRAINT %s' % (t.name, t.pk_name))
            else:
                self.emit('ALTER TABLE %s DROP CONSTRAINT %s' % (t.name, self.name('k')))
            return True
        opts = []
        for c in t.cols:
            if c.check:
                opts.append(('check', c))
            if c.fk:
                opts.append(('fk', c))
        for ix in t.indexes:
            if ix.constraint and ix.unique and ix.name and ix.name != t.pk_name:
                opts.append(('uniq', ix))
        if not opts:
            raise Skip()
        kind, x = self.pick(opts)
        self.touch(t)
        ie = self.pick(['', 'IF EXISTS '])
        if kind == 'check':
            self.emit('ALTER TABLE %s DROP CONSTRAINT %s%s' % (t.name, ie, x.check[2]))
            x.check = None
        elif kind == 'fk':
            self.lock(self.objs.get(x.fk[0]))
            self.emit('ALTER TABLE %s DROP CONSTRAINT %s%s' % (t.name, ie, x.fk[2]))
            x.fk = None
        else:
            self.emit('ALTER TABLE %s DROP CONSTRAINT %s%s' % (t.name, ie, x.name))
            t.indexes.remove(x)
        return True

    def op_add_unique(self, ctx, fail):
        if not ctx.ddl_ok or ctx.in_txn:
            raise Skip()
        t = self.pick_table(ctx)
        cs = [c for c in self.settable_cols(t) if c.t in UNIQ_OK and not self.is_unique(t, c) and not c.fk
              and (c.t != 'varchar' or c.n >= 12) and c.check is None and not c.long]
        if not cs:
            raise Skip()
        c = self.pick(cs)
        name = self.name('k')
        self.lock(t)
        if fail or t.kind != 'plain':
            self.emit('ALTER TABLE %s ADD CONSTRAINT %s UNIQUE (%s)' % (t.name, name, c.name))
            return True
        self.touch(t)
        # Existing rows may hold duplicates, in which case this fails; the
        # model assumes it worked, and from now on writes fresh values.
        self.emit('ALTER TABLE %s ADD CONSTRAINT %s UNIQUE (%s)' % (t.name, name, c.name))
        t.indexes.append(Index(name, 'btree', [c.uid], [c.uid], unique=True, constraint=True))
        return True

    def op_add_fk(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        t = self.pick_table(ctx)
        name = self.name('k')
        p = self.pick(ctx.tables)
        self.lock(t, p)
        if fail:
            cs = [c for c in t.cols if c.t in ('text', 'jsonb', 'date', 'bool')]
            if not cs:
                raise Skip()
            self.emit('ALTER TABLE %s ADD CONSTRAINT %s FOREIGN KEY (%s) REFERENCES %s (id)' % (
                t.name, name, self.pick(cs).name, p.name))
            return True
        cs = [c for c in self.settable_cols(t) if c.t in ('int', 'bigint') and not c.fk and not c.notnull
              and not self.is_unique(t, c) and c.check is None and not self.view_deps(t, c)]
        if not cs:
            raise Skip()
        c = self.pick(cs)
        action = self.wpick([('CASCADE', 5), ('SET NULL', 2.5), ('NO ACTION', 1.5), ('RESTRICT', 1)])
        mode = self.rand()
        self.touch(t)
        if mode < 0.6:
            self.emit('UPDATE %s SET %s = NULL WHERE %s NOT IN (SELECT id FROM %s)' % (t.name, c.name, c.name, p.name))
            self.emit('ALTER TABLE %s ADD CONSTRAINT %s FOREIGN KEY (%s) REFERENCES %s (id) ON DELETE %s' % (
                t.name, name, c.name, p.name, action))
        else:
            self.emit('ALTER TABLE %s ADD CONSTRAINT %s FOREIGN KEY (%s) REFERENCES %s (id) ON DELETE %s NOT VALID' % (
                t.name, name, c.name, p.name, action))
        c.fk = (p.uid, action, name)
        c.may_null = True
        return True

    def op_create_index(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        t = self.pick_table(ctx)
        name = self.name('i')
        self.lock(t)
        cs = [c for c in t.cols if c.name != 'id' and c.gen != 'VIRTUAL' and not c.long]
        if fail:
            k = self.rand()
            if k < 0.2 and not ctx.in_txn and t.kind != 'plain':
                self.emit('CREATE INDEX CONCURRENTLY %s ON %s (id)' % (name, t.name))
            elif k < 0.35 and ctx.in_txn:
                self.emit('CREATE INDEX CONCURRENTLY %s ON %s (id)' % (name, t.name))
            elif k < 0.5:
                bad = [c for c in cs if c.t not in GIN_OK]
                if not bad:
                    raise Skip()
                self.emit('CREATE INDEX %s ON %s USING gin (%s)' % (name, t.name, self.pick(bad).name))
            elif k < 0.6 and t.kind != 'plain' and cs:
                self.emit('CREATE UNIQUE INDEX %s ON %s (%s)' % (name, t.name, self.pick(cs).name))
            elif k < 0.75:
                ts = [c for c in cs if c.t == 'tstz']
                if ts:
                    self.emit("CREATE INDEX %s ON %s (date_trunc('day', %s))" % (name, t.name, ts[0].name))
                else:
                    self.emit('CREATE INDEX %s ON %s (random())' % (name, t.name))
            else:
                ix = [i for i in t.indexes if i.name]
                if not ix:
                    raise Skip()
                self.emit('CREATE INDEX %s ON %s (id)' % (self.pick(ix).name, t.name))
            return True
        if not cs:
            raise Skip()
        k = self.rand()
        conc = (not ctx.in_txn and t.kind == 'plain' and self.chance(0.2))
        c = self.pick(cs)
        unique = False
        partial = False
        plain = True
        where = ''
        include = ''
        if k < 0.3:
            kind = self.pick(['btree', 'btree', 'hash'])
            cols = [c]
            spec = c.name
            if kind == 'btree' and self.chance(0.3) and len(cs) > 1:
                c2 = self.pick([x for x in cs if x is not c])
                cols.append(c2)
                spec += ', ' + c2.name + self.pick(['', ' DESC', ' NULLS FIRST'])
            if kind == 'btree' and self.chance(0.15) and len(cs) > len(cols):
                c3 = self.pick([x for x in cs if x not in cols])
                include = ' INCLUDE (%s)' % c3.name
                cols.append(c3)
            deps = [x.uid for x in cols]
            keys = deps
        elif k < 0.45:
            g = [x for x in cs if x.t in GIN_OK]
            if not g:
                raise Skip()
            c = self.pick(g)
            kind = 'gin'
            ops = ''
            if c.t == 'jsonb' and self.chance(0.4):
                ops = ' jsonb_path_ops'
            spec = c.name + ops
            deps = keys = [c.uid]
        elif k < 0.55:
            b = [x for x in cs if x.t in BRIN_OK]
            if not b:
                raise Skip()
            c = self.pick(b)
            kind = 'brin'
            spec = c.name
            if self.chance(0.3):
                spec += ') WITH (pages_per_range = %d' % self.pick([1, 4, 32])
            deps = keys = [c.uid]
        elif k < 0.7:
            kind = 'btree'
            plain = False
            exprs = {'text': ['lower(%s)', 'length(%s)'], 'int': ['(%s %% 10)', 'abs(%s)'],
                     'jsonb': ["(%s ->> 'a')", 'jsonb_typeof(%s)'], 'arr': ['cardinality(%s)'],
                     'bytea': ['length(%s)'], 'range': ['lower(%s)', 'isempty(%s)'], 'date': ['extract(year FROM %s)'],
                     'num': ['round(%s)'], 'bool': ['(NOT %s)'], 'enum': ['(%s::text)'],
                     'uuid': ['(%s::text)'], 'interval': ['justify_interval(%s)'], 'tstz': ["(%s AT TIME ZONE 'UTC')"]}
            e = self.pick(exprs[FAM[c.t]]) % c.name
            spec = e
            deps = [c.uid]
            keys = []
        else:
            kind = 'btree'
            partial = True
            plain = False
            w = self.pick([x for x in cs])
            spec = c.name
            where = ' WHERE ' + self.pred(w)
            deps = [c.uid, w.uid]
            keys = [c.uid]
        if kind == 'btree' and self.chance(0.15) and t.kind == 'plain' and FAM[c.t] not in ('bool', 'enum', 'range') \
                and not ctx.in_txn and c.t in UNIQ_OK and len(keys) >= 1 and not partial:
            unique = True
        self.touch(t)
        ix = Index(name, kind, keys, deps, unique=unique, plain=plain, partial=partial)
        t.indexes.append(ix)
        sql = 'CREATE %sINDEX %s%s ON %s USING %s (%s)%s%s' % (
            'UNIQUE ' if unique else '', 'CONCURRENTLY ' if conc else '', name, t.name, kind, spec, include, where)
        self.emit(sql)
        return True

    def op_drop_index(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        t = self.pick_table(ctx)
        self.lock(t)
        if fail:
            k = self.rand()
            cons = [i for i in t.indexes if i.constraint and i.name]
            if cons and k < 0.5:
                self.emit('DROP INDEX %s' % self.pick(cons).name)
            elif self.dropped_idx and k < 0.8:
                n = self.pick(self.dropped_idx)
                if any(i.name == n for o in self.tables() for i in o.indexes):
                    raise Skip()
                self.emit('DROP INDEX %s' % n)
            else:
                ix = [i for i in t.indexes if i.name and not i.constraint]
                if not ix or ctx.in_txn is False:
                    raise Skip()
                self.emit('DROP INDEX CONCURRENTLY %s' % self.pick(ix).name)
            return True
        ix = [i for i in t.indexes if i.name and not i.constraint]
        if not ix:
            raise Skip()
        i = self.pick(ix)
        conc = not ctx.in_txn and t.kind == 'plain' and self.chance(0.3)
        self.touch(t)
        t.indexes.remove(i)
        if t.clustered == i.name:
            t.clustered = None
        self.dropped_idx.append(i.name)
        self.emit('DROP INDEX %s%s%s' % ('CONCURRENTLY ' if conc else '', self.pick(['', 'IF EXISTS ']), i.name))
        return True

    def op_reindex(self, ctx, fail):
        if not ctx.ddl_ok or ctx.in_txn or fail:
            return False
        t = self.pick_table(ctx)
        self.lock(t)
        k = self.rand()
        opt, conc = self.pick([('', ''), ('', 'CONCURRENTLY '), ('(VERBOSE false) ', ''),
                               ('(CONCURRENTLY) ', '')])
        ix = [i for i in t.indexes if i.name]
        if k < 0.5 and ix:
            self.emit('REINDEX %sINDEX %s%s' % (opt, conc, self.pick(ix).name))
        elif k < 0.97:
            self.emit('REINDEX %sTABLE %s%s' % (opt, conc, t.name))
        else:
            # What REINDEX SCHEMA public would do, one table at a time and
            # in an order of our own: it takes the tables in the order of
            # their rows in pg_class.
            for name in self.own_relations():
                self.emit('REINDEX %sTABLE %s%s' % (opt, conc, name))
        return True

    # -- views ----------------------------------------------------------------

    def op_create_view(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        t = self.pick_table(ctx)
        cs = [c for c in t.cols if c.name != 'id']
        if not cs:
            raise Skip()
        if fail:
            self.lock(t)
            self.emit('CREATE VIEW %s AS SELECT id, no_such_col FROM %s' % (self.name('v'), t.name))
            return True
        v = View(self.newuid(), self.name('v'), False)
        v.bases = [t.uid]
        pick = self.sample(cs, self.ri(1, 3))
        v.cols = [('id', t.uid, t.cols[0].uid)] + [(c.name, t.uid, c.uid) for c in pick]
        v.refs = [(t.uid, c.uid) for c in [t.cols[0]] + pick]
        fks = [c for c in t.cols if c.fk and self.objs.get(c.fk[0]) in ctx.tables and c.fk[0] != t.uid]
        if fks and self.chance(0.4):
            fc = self.pick(fks)
            p = self.objs[fc.fk[0]]
            pc = [c for c in p.cols if c.name != 'id']
            if pc:
                x = self.pick(pc)
                v.bases.append(p.uid)
                v.refs += [(t.uid, fc.uid), (p.uid, p.cols[0].uid), (p.uid, x.uid)]
                v.cols.append(('p_' + x.name, p.uid, x.uid))
                sql = 'CREATE VIEW %s AS SELECT a.id%s, b.%s AS p_%s FROM %s a JOIN %s b ON b.id = a.%s' % (
                    v.name, ''.join(', a.' + c.name for c in pick), x.name, x.name, t.name, p.name, fc.name)
                self.lock(t, p)
                self.create(v)
                self.emit(sql)
                return True
        w = self.pick(cs)
        v.refs.append((t.uid, w.uid))
        v.simple = True
        sql = 'CREATE VIEW %s AS SELECT %s FROM %s WHERE %s' % (
            v.name, ', '.join(c.name for c in [t.cols[0]] + pick), t.name, self.pred(w))
        self.lock(t)
        self.create(v)
        self.emit(sql)
        return True

    def op_create_matview(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        t = self.pick_table(ctx)
        cs = [c for c in t.cols if c.name != 'id']
        if not cs:
            raise Skip()
        gc = self.pick(cs)
        ac = self.pick(cs)
        v = View(self.newuid(), self.name('mv'), True)
        v.bases = [t.uid]
        v.refs = [(t.uid, gc.uid), (t.uid, ac.uid), (t.uid, t.cols[0].uid)]
        v.agg = ['g', 'n', 'a', 's']
        v.populated = not self.chance(0.15)
        sql = 'CREATE MATERIALIZED VIEW %s AS SELECT %s AS g, count(*) AS n, %s AS a, sum(id) AS s FROM %s GROUP BY 1%s' % (
            v.name, self.grp(gc), self.agg(ac), t.name, '' if v.populated else ' WITH NO DATA')
        self.lock(t)
        self.create(v)
        self.emit(sql)
        if self.chance(0.6):
            v.uniq = self.name('i')
            self.emit('CREATE UNIQUE INDEX %s ON %s (g)' % (v.uniq, v.name))
        return True

    def op_refresh_matview(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        ms = [v for v in ctx.views if v.mat]
        if not ms:
            raise Skip()
        v = self.pick(ms)
        self.lock(v)
        if fail:
            if v.uniq is None and not ctx.in_txn:
                self.emit('REFRESH MATERIALIZED VIEW CONCURRENTLY %s' % v.name)
                return True
            raise Skip()
        conc = v.uniq is not None and v.populated and not ctx.in_txn and self.chance(0.5)
        nodata = not conc and self.chance(0.1)
        self.touch(v)
        v.populated = not nodata
        self.emit('REFRESH MATERIALIZED VIEW %s%s%s' % ('CONCURRENTLY ' if conc else '', v.name,
                                                         ' WITH NO DATA' if nodata else ''))
        return True

    def op_drop_view(self, ctx, fail, mat):
        if not ctx.ddl_ok:
            raise Skip()
        vs = [v for v in ctx.views if v.mat == mat]
        if fail:
            if not vs:
                raise Skip()
            v = self.pick(vs)
            self.lock(v)
            self.emit('DROP %s %s' % ('VIEW' if mat else 'MATERIALIZED VIEW', v.name))
            return True
        if not vs:
            raise Skip()
        v = self.pick(vs)
        self.drop(v)
        self.emit('DROP %s %s%s' % ('MATERIALIZED VIEW' if mat else 'VIEW', self.pick(['', 'IF EXISTS ']), v.name))
        return True

    # -- sequences, enum, partitions -------------------------------------------

    def op_seq(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        seqs = self.seqs()
        k = self.rand()
        if fail:
            if seqs and k < 0.5:
                used = [s for s in seqs if any(c.dflt_seq == s.uid for t in self.tables() for c in t.cols)]
                if used:
                    s = self.pick(used)
                    self.lock(s)
                    self.emit('DROP SEQUENCE %s' % s.name)
                    return True
            # Not in the model: nothing else is to use it.
            n = self.name('s')
            self.emit('CREATE SEQUENCE %s MAXVALUE 2 NO CYCLE' % n)
            self.emit("SELECT nextval('%s'), nextval('%s'), nextval('%s')" % (n, n, n))
            return True
        if not seqs or k < 0.25:
            s = Seq(self.newuid(), self.name('s'))
            opts = self.pick(['', ' START 100', ' INCREMENT 7 START 3', ' MINVALUE -50 START -50 INCREMENT 3',
                              ' AS smallint', ' MAXVALUE 40 CYCLE', ' CACHE 5'])
            self.create(s)
            self.emit('CREATE SEQUENCE %s%s' % (s.name, opts))
            return True
        s = self.pick(seqs)
        users = [t for t in self.tables() if any(c.dflt_seq == s.uid for c in t.cols)]
        if ctx.restricted and users:
            raise Skip()
        if k < 0.55:
            self.touch(s)
            self.emit('ALTER SEQUENCE %s %s' % (s.name, self.pick(['RESTART', 'RESTART WITH %d' % self.ri(1, 300),
                                                                   'INCREMENT BY %d' % self.ri(1, 5), 'NO CYCLE'])))
            return True
        if k < 0.8 or not users:
            for t in users:
                self.touch(t)
            for t in users:
                for c in t.cols:
                    if c.dflt_seq == s.uid:
                        c.dflt_seq = None
            self.drop(s)
            self.emit('DROP SEQUENCE %s%s' % (s.name, ' CASCADE' if users else ''))
            return True
        self.emit("SELECT last_value, is_called FROM %s" % s.name)
        return True

    def op_enum(self, ctx, fail):
        if not ctx.ddl_ok or ctx.in_txn:
            raise Skip()
        e = self.enum
        if fail:
            if self.chance(0.5):
                self.emit("ALTER TYPE mood ADD VALUE '%s'" % self.pick(e.labels))
                return True
            lab = 'tmp%d' % self.ri(0, 10 ** 6)
            self.emit('BEGIN')
            self.emit("ALTER TYPE mood ADD VALUE '%s'" % lab)
            self.emit("SELECT '%s'::mood" % lab)
            self.emit('ROLLBACK')
            return True
        if e.added and self.chance(0.3):
            old = self.pick(e.added)
            new = self.name('m')
            self.touch(e)
            self.emit("ALTER TYPE mood RENAME VALUE '%s' TO '%s'" % (old, new))
            e.labels[e.labels.index(old)] = new
            e.added[e.added.index(old)] = new
            return True
        lab = self.name('m')
        pos = self.pick(['', " BEFORE 'ok'", " AFTER 'sad'", " AFTER '%s'" % self.pick(e.labels)])
        self.touch(e)
        self.emit("ALTER TYPE mood ADD VALUE %s'%s'%s" % (self.pick(['', 'IF NOT EXISTS ']), lab, pos))
        e.labels.append(lab)
        e.added.append(lab)
        return True

    def op_partition(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        ts = [t for t in ctx.tables if t.kind == 'range']
        if not ts:
            raise Skip()
        t = self.pick(ts)
        self.lock(t)
        if fail:
            if not t.parts:
                raise Skip()
            p = self.pick(t.parts)
            self.emit('CREATE TABLE %s_x%d PARTITION OF %s FOR VALUES FROM (%d) TO (%d)' % (
                t.name, self.ri(0, 999), t.name, (p[1] or 0) + 1, p[2] + 5))
            return True
        k = self.rand()
        refs = self.referencing(t)
        if k < 0.25:
            if t.defpart and refs:
                # A partition of a table that a foreign key references cannot
                # be dropped.
                raise Skip()
            if t.defpart:
                self.touch(t)
                self.emit('DROP TABLE %s' % t.defpart)
                t.defpart = None
                hi = t.parts[-1][2] if t.parts else 0
                t.keys = set(x for x in t.keys if x < hi)
            else:
                self.touch(t)
                t.pctr += 1
                t.defpart = '%s_p%d' % (t.name, t.pctr)
                self.emit('CREATE TABLE %s PARTITION OF %s DEFAULT' % (t.defpart, t.name))
            return True
        if k < 0.55:
            # A partition made on its own and attached.
            if any(c.ident or c.gen for c in t.cols) or t.defpart:
                raise Skip()
            lo = t.parts[-1][2] if t.parts else 0
            t.pctr += 1
            pn = '%s_p%d' % (t.name, t.pctr)
            self.touch(t)
            self.emit('CREATE TABLE %s (LIKE %s INCLUDING DEFAULTS INCLUDING CONSTRAINTS)' % (pn, t.name))
            self.emit('ALTER TABLE %s ATTACH PARTITION %s FOR VALUES FROM (%d) TO (%d)' % (t.name, pn, lo, lo + PART_WIDTH))
            t.parts.append([pn, lo, lo + PART_WIDTH])
            return True
        if refs or len(t.parts) < 2:
            raise Skip()
        p = t.parts[0]
        self.touch(t)
        t.parts.pop(0)
        lo, hi = p[1], p[2]
        t.keys = set(x for x in t.keys if not ((lo is None or x >= lo) and x < hi))
        if k < 0.8:
            conc = not ctx.in_txn and not t.defpart and self.chance(0.4)
            self.emit('ALTER TABLE %s DETACH PARTITION %s%s' % (t.name, p[0], ' CONCURRENTLY' if conc else ''))
            self.emit('SELECT count(*), min(id), max(id), sum(hashtext(x::text)) FROM %s x' % p[0])
            self.emit('DROP TABLE %s' % p[0])
        else:
            self.emit('DROP TABLE %s' % p[0])
        return True

    # -- maintenance ------------------------------------------------------------

    def op_vacuum(self, ctx, fail):
        if not ctx.ddl_ok:
            raise Skip()
        if fail:
            if not ctx.in_txn:
                raise Skip()
            t = self.pick_table(ctx)
            self.emit('VACUUM %s' % t.name)
            return True
        if ctx.in_txn:
            raise Skip()
        if self.chance(0.04):
            # Everything the test made, but not the system catalogs, which a
            # VACUUM without a name would also vacuum.
            self.emit('VACUUM %s' % ', '.join(self.own_relations()))
            return True
        t = self.pick_table(ctx)
        self.lock(t)
        opts = ['', '', '(FREEZE) ', '(DISABLE_PAGE_SKIPPING) ', '(INDEX_CLEANUP ON) ', '(TRUNCATE false) ',
                '(PARALLEL 2) ', '(SKIP_LOCKED) ']
        if t.kind == 'plain':
            opts += ['(ANALYZE) ', 'ANALYZE ', '(FREEZE, ANALYZE) ']
        self.emit('VACUUM %s%s' % (self.pick(opts), t.name))
        return True

    def op_vacuum_full(self, ctx, fail):
        if not ctx.ddl_ok or ctx.in_txn or fail:
            return False
        t = self.pick_table(ctx)
        self.lock(t)
        self.emit('VACUUM %s%s' % (self.pick(['FULL ', '(FULL) ', '(FULL, FREEZE) ']), t.name))
        return True

    def op_analyze(self, ctx, fail):
        if not ctx.ddl_ok or fail:
            return False
        # Never the root of a partitioned table, nor everything at once:
        # sampling the partitions of a tree takes from each a share in
        # proportion to its pages, and a partition with more live rows than
        # its share is sampled at random.
        t = self.pick_table(ctx)
        self.lock(t)
        if t.kind == 'range':
            if not t.parts:
                raise Skip()
            self.emit('ANALYZE %s' % self.pick(t.parts)[0])
            return True
        if t.kind == 'hash':
            self.emit('ANALYZE %s' % self.pick(t.hparts))
            return True
        cs = [c for c in t.cols if c.name != 'id']
        if cs and self.chance(0.3):
            self.emit('ANALYZE %s (%s)' % (t.name, ', '.join(c.name for c in self.sample(cs, 2))))
        else:
            self.emit('ANALYZE %s' % t.name)
        return True

    def op_cluster(self, ctx, fail):
        if not ctx.ddl_ok or ctx.in_txn:
            raise Skip()
        t = self.pick_table(ctx)
        self.lock(t)
        if fail:
            bad = [i for i in t.indexes if i.name and (i.kind != 'btree' or i.partial)]
            if bad:
                self.emit('CLUSTER %s USING %s' % (t.name, self.pick(bad).name))
                return True
            if t.clustered is None:
                self.emit('CLUSTER %s' % t.name)
                return True
            raise Skip()
        if t.clustered and self.chance(0.4):
            self.emit('CLUSTER %s' % t.name)
            return True
        good = [i for i in t.indexes if i.name and i.kind == 'btree' and not i.partial]
        if not good:
            raise Skip()
        i = self.pick(good)
        self.touch(t)
        if t.kind == 'plain':
            t.clustered = i.name
        self.emit('CLUSTER %s USING %s' % (t.name, i.name))
        return True

    def op_checkpoint(self, ctx, fail):
        if not ctx.ddl_ok or ctx.in_txn or fail:
            return False
        self.emit('CHECKPOINT')
        return True

    # -- failures of other kinds ----------------------------------------------

    def op_fail_misc(self, ctx):
        k = self.rand()
        ts = ctx.tables
        if k < 0.12 and self.dropped_tables and not ctx.restricted:
            n = self.pick(self.dropped_tables)
            if any(o.name == n for o in self.objs.values()):
                raise Skip()
            self.emit('SELECT count(*) FROM %s' % n)
            return True
        if not ts:
            self.emit('SELECT 1/0')
            return True
        t = self.pick(ts)
        self.lock(t)
        if k < 0.25:
            gone = [n for tu, n in self.dropped_cols if tu == t.uid and t.col(n) is None]
            self.emit('SELECT %s FROM %s ORDER BY id LIMIT 3' % (self.pick(gone) if gone else 'nope', t.name))
            return True
        if k < 0.35:
            # Balanced quotes and parentheses: the runner splits statements
            # the way psql does, and an open parenthesis would swallow the
            # statements after it.
            self.emit(self.pick(['SELEC id FROM %s', 'SELECT id FROM %s WHERE', 'SELECT id, FROM %s',
                                 'INSERT INTO %s VALUES ()', 'UPDATE %s SET WHERE id = 1']) % t.name)
            return True
        cs = [c for c in t.cols if c.name != 'id']
        if k < 0.5 and cs:
            c = self.pick(cs)
            f = FAM[c.t]
            if f == 'text':
                e = '%s + 1' % c.name
            elif f in ('int', 'num'):
                e = "%s || 1 = 'x'" % c.name if False else '%s = true' % c.name
            elif f == 'jsonb':
                e = '%s = 5' % c.name
            else:
                e = '%s = 42' % c.name
            self.emit('SELECT id FROM %s WHERE %s ORDER BY id LIMIT 3' % (t.name, e))
            return True
        if k < 0.6:
            self.emit('SELECT id, 1 / (id - id) FROM %s ORDER BY id LIMIT 3' % t.name)
            return True
        if k < 0.7:
            nums = [c for c in cs if c.t in ('int', 'smallint')]
            if nums:
                c = self.pick(nums)
                self.emit('SELECT sum(%s * 2147483647 * 2) FROM %s WHERE %s > 1' % (c.name, t.name, c.name))
            else:
                self.emit('SELECT 2147483647 + id FROM %s ORDER BY id DESC LIMIT 1' % t.name)
            return True
        if k < 0.8:
            bad = [c for c in cs if self.bad_value(c)]
            if not bad:
                self.emit("SELECT 'x'::int")
                return True
            c = self.pick(bad)
            self.emit('SELECT %s::%s' % (self.bad_value(c), c.sqltype()))
            return True
        if k < 0.9:
            if t.keys:
                ks = sorted(t.keys)
                self.emit("SELECT id FROM %s WHERE id = ANY ('{%d,x}') ORDER BY id" % (t.name, ks[0]))
            else:
                self.emit("SELECT * FROM %s WHERE id = 'abc'" % t.name)
            return True
        self.emit('SELECT nosuchfunc(id) FROM %s' % t.name)
        return True

    # -----------------------------------------------------------------------
    # Transactions

    def op_begin(self, ctx, fail):
        s = ctx.sess
        if s.txn is not None or fail:
            return False
        iso = self.wpick([('READ COMMITTED', 6), ('REPEATABLE READ', 2), ('SERIALIZABLE', 1.5)])
        if iso == 'READ COMMITTED':
            self.emit(self.pick(['BEGIN', 'START TRANSACTION', 'BEGIN ISOLATION LEVEL READ COMMITTED']))
        else:
            self.emit('BEGIN ISOLATION LEVEL %s' % iso)
        s.txn = Txn(iso)
        return True

    def end_txn(self, s, commit):
        txn = s.txn
        if commit and not txn.aborted:
            self.emit(self.pick(['COMMIT', 'COMMIT', 'END']))
        else:
            self.emit(self.pick(['ROLLBACK', 'ROLLBACK', 'ABORT']) if not commit else 'COMMIT')
            self.restore(txn, 0)
        s.txn = None

    def txn_op(self, ctx):
        s = ctx.sess
        txn = s.txn
        if txn.aborted:
            k = self.rand()
            if k < 0.25:
                t = ctx.tables[0] if ctx.tables else None
                self.emit('SELECT count(*) FROM %s' % t.name if t else 'SELECT 1')
                return
            sps = [i for i, l in enumerate(txn.levels) if l['sp']]
            if sps and k < 0.7:
                i = self.pick(sps)
                self.emit('ROLLBACK TO %s%s' % (self.pick(['', 'SAVEPOINT ']), txn.levels[i]['sp']))
                self.restore(txn, i)
                for lvl in txn.levels[i:]:
                    lvl['saved'] = {}
                txn.levels = txn.levels[:i + 1]
                txn.aborted = False
                return
            self.end_txn(s, self.chance(0.3))
            return
        choices = [('savepoint', 2.5), ('commit', 1 + 1.2 * txn.n), ('rollback', 0.3 + 0.35 * txn.n)]
        if len(txn.levels) > 1:
            choices += [('release', 1), ('rollback_to', 1.5)]
        what = self.wpick(choices)
        if txn.n > 14:
            what = self.pick(['commit', 'rollback'])
        if what == 'savepoint':
            txn.spctr += 1
            sp = 'sp%d' % txn.spctr
            self.emit('SAVEPOINT %s' % sp)
            txn.levels.append({'sp': sp, 'saved': {}})
        elif what == 'release':
            i = self.ri(1, len(txn.levels) - 1)
            self.emit('RELEASE %s%s' % (self.pick(['', 'SAVEPOINT ']), txn.levels[i]['sp']))
            parent = txn.levels[i - 1]['saved']
            for lvl in txn.levels[i:]:
                for uid in sorted(lvl['saved']):
                    if uid not in parent:
                        parent[uid] = lvl['saved'][uid]
            txn.levels = txn.levels[:i]
        elif what == 'rollback_to':
            i = self.ri(1, len(txn.levels) - 1)
            self.emit('ROLLBACK TO %s%s' % (self.pick(['', 'SAVEPOINT ']), txn.levels[i]['sp']))
            self.restore(txn, i)
            txn.levels = txn.levels[:i + 1]
            txn.levels[i]['saved'] = {}
        elif what == 'commit':
            self.end_txn(s, True)
        else:
            self.end_txn(s, False)

    # -----------------------------------------------------------------------
    # The loop

    OPS = [
        ('insert', 8, 'w'), ('insert_series', 3, 'w'), ('insert_select', 2.5, 'w'), ('upsert', 3.5, 'w'),
        ('update_key', 4, 'w'), ('update_range', 2.5, 'w'), ('update_pred', 2.5, 'w'),
        ('update_from', 2, 'w'), ('update_subsel', 1.5, 'w'),
        ('delete_key', 2.5, 'w'), ('delete_range', 1.5, 'w'), ('delete_pred', 1.2, 'w'),
        ('delete_using', 1, 'w'), ('delete_subsel', 1, 'w'),
        ('merge', 3, 'w'), ('copy', 3, 'w'), ('truncate', 0.35, 'w'), ('update_view', 0.5, 'w'),
        ('read_point', 2.5, 'r'), ('read_range', 3, 'r'), ('read_pred', 2.5, 'r'), ('read_join2', 3, 'r'),
        ('read_join3', 1.5, 'r'), ('read_agg', 3.5, 'r'), ('read_rollup', 1, 'r'), ('read_window', 2, 'r'),
        ('read_setop', 1.5, 'r'), ('read_exists', 2, 'r'), ('read_distinct', 1.5, 'r'),
        ('read_offset', 1.5, 'r'), ('read_cte', 1.5, 'r'), ('read_checksum', 3, 'r'),
        ('read_view', 2, 'r'), ('read_parts', 0.6, 'r'), ('seq_read', 0.8, 'r'), ('explain', 1.5, 'r'),
        ('parallel', 1.2, 'r'),
        ('add_column', 1.5, 'd'), ('drop_column', 0.7, 'd'), ('rename_column', 0.5, 'd'),
        ('alter_type', 1, 'd'), ('set_default', 0.6, 'd'), ('drop_default', 0.3, 'd'),
        ('set_not_null', 0.6, 'd'), ('drop_not_null', 0.4, 'd'), ('add_check', 0.8, 'd'),
        ('validate', 0.3, 'd'), ('drop_constraint', 0.5, 'd'), ('add_unique', 0.4, 'd'),
        ('add_fk', 0.6, 'd'), ('create_index', 2, 'd'), ('drop_index', 0.7, 'd'), ('reindex', 0.5, 'd'),
        ('create_table', 0.45, 'd'), ('drop_table', 0.3, 'd'), ('rename_table', 0.2, 'd'),
        ('create_view', 0.6, 'd'), ('drop_view', 0.25, 'd'), ('create_matview', 0.4, 'd'),
        ('refresh_matview', 0.6, 'd'), ('drop_matview', 0.2, 'd'), ('seq', 0.8, 'd'),
        ('enum', 0.25, 'd'), ('partition', 0.7, 'd'),
        ('vacuum', 1, 'd'), ('vacuum_full', 0.3, 'd'), ('analyze', 0.8, 'd'), ('cluster', 0.3, 'd'),
        ('checkpoint', 0.25, 'd'),
        ('begin', 4, 't'), ('visit', 3, 'v'),
    ]

    def dispatch(self, name, ctx, fail):
        if name.startswith('read_') and name != 'read_view':
            return self.op_read(ctx, fail, name[5:])
        if name.startswith('update_') and name != 'update_view':
            return self.op_update(ctx, fail, name[7:])
        if name.startswith('delete_'):
            return self.op_delete(ctx, fail, name[7:])
        if name == 'drop_view':
            return self.op_drop_view(ctx, fail, False)
        if name == 'drop_matview':
            return self.op_drop_view(ctx, fail, True)
        return getattr(self, 'op_' + name)(ctx, fail)

    def step(self, ctx, allow_visit=True):
        s = ctx.sess
        if s.txn is not None and s.txn.aborted:
            self.txn_op(ctx)
            return
        if s.txn is not None and self.chance(0.25 + 0.03 * s.txn.n):
            self.txn_op(ctx)
            return
        while True:
            pairs = []
            for name, w, kind in self.OPS:
                if kind == 'v' and (not allow_visit or s.name != 'main'):
                    continue
                if kind == 't' and s.txn is not None:
                    continue
                if kind == 'd' and not ctx.ddl_ok:
                    continue
                if name == 'create_table' and len(self.tables()) < 6:
                    w *= 6
                if name == 'create_table' and len(self.tables()) > 10:
                    w = 0.05
                pairs.append((name, w))
            name = self.wpick(pairs)
            fail = self.chance(0.085) and name not in ('begin', 'visit')
            if name == 'visit':
                if self.visit():
                    return
                continue
            try:
                if self.dispatch(name, ctx, fail):
                    if fail and s.txn is not None:
                        s.txn.aborted = True
                    return
                if fail:
                    if self.op_fail_misc(ctx):
                        if s.txn is not None:
                            s.txn.aborted = True
                        return
            except Skip:
                pass

    def visit(self):
        main = self.S['main']
        s2 = self.S['s2']
        ctx = self.ctx_for(s2)
        if not ctx.tables:
            return False
        self.directive('session s2')
        self.sess = s2
        self.last_visit = self.opno
        n = self.ri(1, 4)
        if self.chance(0.3):
            self.op_begin(ctx, False)
        for _ in range(n):
            ctx = self.ctx_for(s2)
            if not ctx.tables:
                break
            self.step(ctx, allow_visit=False)
        if s2.txn is not None:
            self.end_txn(s2, self.chance(0.7))
        self.directive('session main')
        self.sess = main
        return True

    def idle(self):
        return self.S['main'].txn is None and self.S['s2'].txn is None

    def restart(self, mode):
        if mode == 'immediate':
            # The last statement before a crash is a committed write, so that
            # everything before it is on disk (README).
            self.marks += 1
            self.emit('INSERT INTO soak_marks VALUES (%d)' % self.marks)
        self.directive('restart %s' % mode)
        for s in self.S.values():
            s.seqs_used = set()
            s.lastval = False

    # -----------------------------------------------------------------------

    def schema(self):
        self.lines.append('CREATE TYPE mood AS ENUM (\'sad\', \'ok\', \'happy\');')
        self.nstmt += 1
        e = Enum(self.newuid(), 'mood', ['sad', 'ok', 'happy'])
        self.objs[e.uid] = e
        self.enum_uid = e.uid
        self.emit('CREATE TABLE soak_marks (n int PRIMARY KEY)')
        ctx = self.ctx_for(self.sess)
        s = Seq(self.newuid(), self.name('s'))
        self.objs[s.uid] = s
        self.emit('CREATE SEQUENCE %s' % s.name)
        for kind in ['plain', 'plain', 'plain', 'range', 'plain', self.pick(['plain', 'hash', 'like'])]:
            ctx = self.ctx_for(self.sess)
            self.op_create_table(ctx, False, kind)
        for t in self.tables():
            ctx = self.ctx_for(self.sess)
            for _ in range(self.ri(1, 4)):
                ctx.tables = [t]
                try:
                    self.op_copy(ctx, False)
                except Skip:
                    pass
            for _ in range(self.ri(0, 2)):
                try:
                    self.op_create_index(ctx, False)
                except Skip:
                    pass

    def run(self):
        out = []
        out.append('-- Generated by compat/behavior/gen/soak.py: do not edit by hand.')
        out.append('-- Regenerate with:')
        out.append('--   python3 compat/behavior/gen/soak.py --seed %d --steps %d > compat/behavior/tests/soak/seed_%d.sql'
                   % (self.seed, self.steps, self.seed))
        out.append('-- A seeded random sequence of writes, reads, schema changes, transactions,')
        out.append('-- a second session, maintenance, state snapshots and restarts.  About one')
        out.append('-- statement in ten is meant to fail; none is marked.')
        out.append('--@ errors unchecked')
        out.append('--@ config max_parallel_maintenance_workers = 0')
        out.append('')
        self.schema()
        events = {}
        nfast = self.ri(1, 2)
        for _ in range(nfast):
            events[self.ri(100, self.steps - 50)] = 'fast'
        if self.chance(0.6):
            events[self.ri(100, self.steps - 50)] = 'immediate'
        next_snap = self.ri(200, 300)
        pending = []
        for i in range(self.steps):
            if i in events:
                pending.append(events[i])
            if self.idle():
                if pending:
                    self.restart(pending.pop(0))
                if i >= next_snap:
                    self.directive('snapshot')
                    next_snap = i + self.ri(200, 300)
            self.opno = i
            # An idle session that falls far behind on cache invalidations
            # is signalled to catch up; if it is slow to, it gets a full
            # cache reset instead, which forgets the block it last inserted
            # into, so where its next row goes would depend on timing.  Keep
            # the second session from idling long.
            if i - self.last_visit > 60 and self.visit():
                continue
            ctx = self.ctx_for(self.sess)
            self.step(ctx)
        main = self.S['main']
        if main.txn is not None:
            self.end_txn(main, True)
        for t in self.tables():
            self.emit('SELECT count(*), sum(hashtext(t::text)) FROM %s t' % t.name)
        out.extend(self.lines)
        return '\n'.join(out) + '\n'


def _col_by_uid(self, uid):
    for c in self.cols:
        if c.uid == uid:
            return c
    return None


Table.col_by_uid = _col_by_uid


def main():
    ap = argparse.ArgumentParser(description='Generate a soak test for the behavior suite.')
    ap.add_argument('--seed', type=int, required=True)
    ap.add_argument('--steps', type=int, default=3000)
    a = ap.parse_args()
    g = Gen(a.seed, a.steps)
    text = g.run()
    sys.stdout.buffer.write(text.encode('utf-8'))
    sys.stderr.write('soak.py: seed %d, %d operations, %d statements\n' % (a.seed, a.steps, g.nstmt))


if __name__ == '__main__':
    main()

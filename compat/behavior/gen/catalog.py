#!/usr/bin/env python3
"""Generate behavior tests that call everything in the oracle's catalog.

Reads pg_proc, pg_operator, pg_cast, pg_type and pg_aggregate from a
throwaway cluster of the oracle (pristine PostgreSQL 19) and writes test
files under compat/behavior/tests/generated/: every SQL-callable function,
operator, cast, type input/output routine, aggregate and window function,
called with ordinary and with awkward arguments.  The runner compares what
the oracle and the port answer to each call, value or error.

    python3 compat/behavior/gen/catalog.py --oracle .oracle/install

regenerates everything.  The output depends only on the catalog and on this
file: everything is sorted, nothing depends on hashing or on the time.

    python3 compat/behavior/gen/catalog.py --oracle .oracle/install --probe REPORT [--record-exclusions]

also runs every generated statement once in the throwaway cluster, through
a PL/pgSQL wrapper that catches errors, and writes to REPORT the SQLSTATEs,
the statements that took longest and any that crashed the server or raised
an internal error; --record-exclusions adds those to catalog-excluded.tsv.
That is how the statement exclusions were found.

Plain Python 3.9, standard library only.  See README.md beside this file.
"""

import argparse
import collections
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
SUITE = os.path.dirname(HERE)
OUT = os.path.join(SUITE, "tests", "generated")
COMMAND = "python3 compat/behavior/gen/catalog.py --oracle .oracle/install"

# No more statements than this in one file.
FILE_LIMIT = 3000


def lit(s):
    """A string literal for s."""
    if any(ord(c) < 32 or ord(c) == 127 for c in s):
        out = []
        for c in s:
            if c == "\\":
                out.append("\\\\")
            elif c == "'":
                out.append("''")
            elif c == "\t":
                out.append("\\t")
            elif c == "\n":
                out.append("\\n")
            elif ord(c) < 32 or ord(c) == 127:
                out.append("\\x%02x" % ord(c))
            else:
                out.append(c)
        return "E'" + "".join(out) + "'"
    return "'" + s.replace("'", "''") + "'"

# ---------------------------------------------------------------------------
# Values.
#
# For each type, the inputs (text, as typed in a literal) that calls are made
# with.  NULL is added to every list.  `full` is what one-argument functions
# and casts get; `reduced` (about four, plus NULL) is what pairs are made of;
# `base` is the ordinary value used for the other arguments when one argument
# of a longer call is varied; `extra` are more inputs for the type I/O tests
# only: malformed ones, ones just out of range, other spellings.
#
# Every `full` value must be valid input: the generator checks that against
# the oracle and stops if one is not.
# ---------------------------------------------------------------------------

LONG_TEXT = "abcdefghij" * 30
MULTIBYTE = "h\u00e9llo w\u00f6rld \u2603 \u65e5\u672c\u8a9e \U0001F600"

VALUES = {}


def values(typname, full, reduced=None, base=None, extra=()):
    full = list(full)
    VALUES[typname] = {
        "full": full,
        "reduced": list(reduced) if reduced is not None else full[:4],
        "base": base if base is not None else (full[1] if len(full) > 1 else (full[0] if full else None)),
        "extra": list(extra),
    }


COMMON_BAD = ["", " ", "garbage", "\x01"]

values("bool", ["t", "f"], ["t", "f"], "t",
       COMMON_BAD + ["tru", "truex", "maybe", "2", " t ", "on", "OFF", "1", "0", "y", "no", "of", "yes please"])

INT_BAD = COMMON_BAD + ["1.5", "1e3", "abc", "--1", "+", "-", "+5", " 12 ", "12 x", "_1", "1__0", "1_000",
                        "0x1F", "0o17", "0b101", "0x", "00000000000000000000000001", "\t3\n", "\uff11"]
values("int2", ["0", "1", "-1", "42", "32767", "-32768", "32766", "-32767"],
       ["0", "1", "-1", "32767", "-32768"], "3",
       INT_BAD + ["32768", "-32769", "0x7FFF", "0x8000", "-0x8000", "99999999999"])
values("int4", ["0", "1", "-1", "42", "2147483647", "-2147483648", "2147483646", "-2147483647"],
       ["0", "1", "-1", "2147483647", "-2147483648"], "3",
       INT_BAD + ["2147483648", "-2147483649", "0x7FFFFFFF", "0x80000000", "-0x80000000", "9" * 30])
values("int8", ["0", "1", "-1", "42", "9223372036854775807", "-9223372036854775808",
                "9223372036854775806", "-9223372036854775807"],
       ["0", "1", "-1", "9223372036854775807", "-9223372036854775808"], "3",
       INT_BAD + ["9223372036854775808", "-9223372036854775809", "0x7FFFFFFFFFFFFFFF",
                  "-0x8000000000000000", "0x8000000000000000", "9" * 40])
values("float4", ["0", "-0", "1.5", "-2.25", "3.4028235e+38", "-3.4028235e+38", "1.1754944e-38",
                  "1e-45", "NaN", "Infinity", "-Infinity", "0.1"],
       ["0", "1.5", "-2.25", "Infinity", "NaN"], "1.5",
       COMMON_BAD + ["3.5e38", "-3.5e38", "1e-46", "abc", "1.5x", "inf", "-inf", "nan", "+Infinity",
                     "1e", ".5", "5.", "1.5e+", "  1.5  ", "0x10", "1" * 60, "infinityx", "1,5"])
values("float8", ["0", "-0", "1.5", "-2.25", "1.7976931348623157e+308", "-1.7976931348623157e+308",
                  "2.2250738585072014e-308", "5e-324", "NaN", "Infinity", "-Infinity", "0.1", "1e+15"],
       ["0", "1.5", "-2.25", "Infinity", "NaN"], "1.5",
       COMMON_BAD + ["1.8e308", "-1.8e308", "1e-400", "4e-324", "abc", "1.5x", "inf", "-inf", "nan",
                     "1e", ".5", "5.", "1.5e+", "  1.5  ", "0x10", "1" * 400, "1e-310", "1,5"])
values("numeric", ["0", "1.5", "-2.25", "42", "NaN", "Infinity", "-Infinity", "1e+100", "-1e-100",
                   "123456789012345678901234567890.123456789", "0.000000000000000000001", "-0"],
       ["0", "1.5", "-2.25", "NaN", "Infinity"], "1.5",
       COMMON_BAD + ["1e131072", "1e-16384", "1e-16383", "abc", "1.2.3", "1e", ".", "-", "0x1A",
                     "0b101", "1_000.5", "1e+", "  2  ", "+inf", "-inf", "infinity", "1" * 1000,
                     "0." + "0" * 1000 + "1", "1_", "1e1_0"])
values("money", ["0", "1.5", "-2.25", "92233720368547758.07", "-92233720368547758.08", "$1,000.00",
                 "(3.50)"],
       ["0", "1.5", "-2.25", "92233720368547758.07"], "1.5",
       COMMON_BAD + ["92233720368547758.08", "-92233720368547758.09", "$", "1.005", "1e3", "1,2,3",
                     "$-1", "--1", "1.2.3"])
values("oid", ["0", "1", "1259", "4294967295", "4294967294"], ["0", "1259", "4294967295"], "1259",
       COMMON_BAD + ["4294967296", "-1", "-2147483648", "-2147483649", "1.0", "0x10"])
values("oid8", ["0", "1", "1259", "18446744073709551615", "18446744073709551614"],
       ["0", "1259", "18446744073709551615"], "1259",
       COMMON_BAD + ["18446744073709551616", "-1", "1.0"])
values("xid", ["0", "1", "3", "4294967295"], ["0", "3", "4294967295"], "3",
       COMMON_BAD + ["4294967296", "-1"])
values("cid", ["0", "1", "3", "4294967295"], ["0", "3", "4294967295"], "3",
       COMMON_BAD + ["4294967296", "-1"])
values("xid8", ["0", "1", "3", "18446744073709551615"], ["0", "3", "18446744073709551615"], "3",
       COMMON_BAD + ["18446744073709551616", "-1"])

TEXT_FULL = ["", "abc", "Hello, World!", MULTIBYTE, " padded  ", "a%b_c\\d", LONG_TEXT, "42", "NULL",
             "tab\tnew\nline"]
values("text", TEXT_FULL, ["", "abc", MULTIBYTE, "42"], "abc", [])
values("varchar", ["", "abc", MULTIBYTE, " padded  ", LONG_TEXT, "42"], ["", "abc", MULTIBYTE, "42"], "abc", [])
values("bpchar", ["", "abc", "abc   ", MULTIBYTE, LONG_TEXT, "42"], ["", "abc", "abc   ", MULTIBYTE], "abc", [])
values("name", ["", "abc", "pg_class", "postgres", "x" * 63, "y" * 70, MULTIBYTE, "\u00e9" * 40],
       ["", "abc", "postgres", MULTIBYTE], "abc", [])
values("char", ["a", "", "Z", "\\101", "\u00e9", "ab"], ["a", "", "\\101", "\u00e9"], "a",
       ["\\1", "\\400", "\\", "\\1011"])
values("refcursor", ["", "abc", "unnamed portal"], ["", "abc"], "abc", [])
values("bytea", ["", "\\x", "\\xdeadbeef", "\\x00", "abc", "\\000\\001\\377", "\\x" + "0123456789abcdef" * 20,
                 "a\\\\b"],
       ["", "\\xdeadbeef", "\\x00", "abc"], "\\xdeadbeef",
       ["\\x1", "\\xzz", "\\", "\\400", "\\x 12", "\\x12 34", "\\x12\t34", "\\08", "\\x0g", "\\\\"])

values("date", ["2000-01-01", "1970-01-01", "2024-02-29", "epoch", "infinity", "-infinity",
                "4714-11-24 BC", "5874897-12-31", "0001-01-01", "0001-12-31 BC"],
       ["2000-01-01", "epoch", "infinity", "4714-11-24 BC"], "2000-01-01",
       COMMON_BAD + ["4714-11-23 BC", "5874898-01-01", "2000-02-30", "1999-02-29", "2000-13-01",
                     "2000-01-32", "2000-01-01 x", "J2451545", "20000101", "1/2/2000", "Jan 8 1999",
                     "2000-1-1", "99-01-08", "0000-01-01", "2000-01-01 12:00", "January 8, 99 BC",
                     "1999.008", "J-1", "allballs", "2000-01-01 PST"])
values("time", ["00:00:00", "12:34:56.789", "23:59:59.999999", "24:00:00", "allballs", "04:05 PM"],
       ["00:00:00", "12:34:56.789", "24:00:00", "23:59:59.999999"], "12:34:56.789",
       COMMON_BAD + ["24:00:01", "25:00:00", "12:60:00", "12:00:61", "-01:00", "12:34:56.1234567",
                     "12:34:56 x", "T12:34", "121314", "24:00:00.000001", "23:59:59.9999995",
                     "12:00:00+05", "13:00 PM", "12:00:60"])
values("timetz", ["00:00:00+00", "12:34:56.789-07", "24:00:00+00", "23:59:59.999999-15:59",
                  "12:00:00+15:59:59", "04:05:06 PST"],
       ["00:00:00+00", "12:34:56.789-07", "24:00:00+00", "12:00:00+15:59:59"], "12:34:56.789-07",
       COMMON_BAD + ["12:00+16", "12:00-16:00:01", "24:00:01+00", "12:00 America/New_York", "12:00:00+5:30:30x",
                     "12:00:00", "2000-01-01 12:00 America/New_York", "12:00 XYZ"])
values("timestamp", ["2000-01-01 00:00:00", "1970-01-01 00:00:00", "2024-02-29 12:34:56.789012", "epoch",
                     "infinity", "-infinity", "4714-11-24 00:00:00 BC", "294276-12-31 23:59:59.999999",
                     "1999-12-31 24:00:00"],
       ["2000-01-01 00:00:00", "2024-02-29 12:34:56.789012", "infinity", "4714-11-24 00:00:00 BC"],
       "2024-02-29 12:34:56.789012",
       COMMON_BAD + ["294277-01-01 00:00:00", "4714-11-23 23:59:59 BC", "2000-01-01 25:00:00",
                     "2000-01-01T12:00:00", "2000-01-01 12:00:00 x", "J2451545.5", "2000-01-01 12:00:00+05",
                     "294276-12-31 23:59:59.9999995", "2000-02-30 00:00:00", "Sat Jan 01 00:00:00 2000",
                     "2000-01-01 allballs", "19990108 040506"])
values("timestamptz", ["2000-01-01 00:00:00+00", "1970-01-01 00:00:00+00", "2024-02-29 12:34:56.789012+05:30",
                       "epoch", "infinity", "-infinity", "4714-11-24 00:00:00+00 BC",
                       "294276-12-31 23:59:59.999999+00", "2000-06-01 12:00:00 America/New_York",
                       "1900-01-01 00:00:00 Europe/Amsterdam"],
       ["2000-01-01 00:00:00+00", "2024-02-29 12:34:56.789012+05:30", "infinity", "-infinity"],
       "2024-02-29 12:34:56.789012+05:30",
       COMMON_BAD + ["294277-01-01 00:00:00+00", "4714-11-23 23:59:59+00 BC", "2000-01-01 00:00:00+16",
                     "2000-01-01 00:00:00 Nowhere/Never", "2000-01-01 00:00:00 x", "2000-01-01T00:00:00Z",
                     "2000-01-01 00:00:00 PST8PDT", "2000-01-01 00:00:00 UTC+3", "2000-01-01 00:00 +05:30:15",
                     "2000-03-26 02:30:00 Europe/London", "2000-10-29 01:30:00 Europe/London"])
values("interval", ["00:00:00", "1 day", "1 year 2 mons -3 days 04:05:06.789", "-1 day +02:00:00",
                    "178000000 years", "-178000000 years", "infinity", "-infinity", "@ 1 minute ago",
                    "P1Y2M3DT4H5M6S", "2147483647 days", "0.5 months", "1.5 years"],
       ["00:00:00", "1 day", "1 year 2 mons -3 days 04:05:06.789", "infinity"], "1 day",
       COMMON_BAD + ["2147483648 days", "178956971 years", "-2147483649 months", "-2147483648 months",
                     "1 fortnight", "P", "PT", "1 day 2", "@", "1:2:3:4", "12 days 7",
                     "P1Y2M3DT4H5M6.789S", "1 2 3", "P0001-02-03T04:05:06", "9223372036854775807 microseconds",
                     "2562047788:00:54.775808", "1 week ago ago"])
BITS = ["", "0", "1", "10101010", "1" * 64 + "0" * 36, "11110000"]
values("bit", BITS, ["", "1", "10101010", "11110000"], "10101010",
       ["2", "x1F", "X1f", "b101", "10 1", "x", "xg", " 1", "1 "])
values("varbit", BITS, ["", "1", "10101010", "11110000"], "10101010",
       ["2", "x1F", "X1f", "b101", "10 1", "x", "xg", " 1", "1 "])
values("uuid", ["00000000-0000-0000-0000-000000000000", "ffffffff-ffff-ffff-ffff-ffffffffffff",
                "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11", "01890a5d-ac96-774b-bcce-b302099a8057",
                "6ba7b810-9dad-11d1-80b4-00c04fd430c8"],
       ["00000000-0000-0000-0000-000000000000", "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
        "01890a5d-ac96-774b-bcce-b302099a8057"], "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
       COMMON_BAD + ["{a0eebc99-9c0b4ef8-bb6d6bb9-bd380a11}", "A0EEBC999C0B4EF8BB6D6BB9BD380A11",
                     "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a1", "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a111",
                     "g0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11", "a0ee-bc99-9c0b-4ef8-bb6d-6bb9-bd38-0a11",
                     "{a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11", "a0eebc999c0b4ef8bb6d6bb9bd380a11}"])
values("inet", ["0.0.0.0", "192.168.1.1/24", "255.255.255.255", "10.0.0.0/8", "::", "::1",
                "2001:db8::ff00:42:8329/64", "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff/128", "::ffff:1.2.3.4/120"],
       ["192.168.1.1/24", "10.0.0.0/8", "::1", "2001:db8::ff00:42:8329/64"], "192.168.1.1/24",
       COMMON_BAD + ["256.0.0.0", "1.2.3.4/33", "1.2.3", "1.2.3.4.5", "::1/129", ":::", "1.2.3.4/24 x",
                     "01.02.03.04", "1.2.3.4/-1", "::ffff:1.2.3.4.5", "1:2:3:4:5:6:7:8:9"])
values("cidr", ["0.0.0.0/0", "192.168.1.0/24", "10/8", "255.255.255.255/32", "::/0", "2001:db8::/32", "::1/128"],
       ["0.0.0.0/0", "192.168.1.0/24", "2001:db8::/32", "255.255.255.255/32"], "192.168.1.0/24",
       COMMON_BAD + ["192.168.1.1/24", "10.0.0.0/7", "1.2.3.4/33", "10", "2001:db8::1/32", "::/129"])
values("macaddr", ["00:00:00:00:00:00", "ff:ff:ff:ff:ff:ff", "08:00:2b:01:02:03", "0800.2b01.0203",
                   "08-00-2b-01-02-03", "08002b:010203"],
       ["00:00:00:00:00:00", "ff:ff:ff:ff:ff:ff", "08:00:2b:01:02:03"], "08:00:2b:01:02:03",
       COMMON_BAD + ["08:00:2b:01:02", "08:00:2b:01:02:03:04", "gg:00:2b:01:02:03", "08:00:2b:01:02:3",
                     "08:00:2b:01:02:03 x", "08002b010203"])
values("macaddr8", ["00:00:00:00:00:00:00:00", "ff:ff:ff:ff:ff:ff:ff:ff", "08:00:2b:01:02:03:04:05",
                    "08:00:2b:01:02:03", "08002b0102030405"],
       ["00:00:00:00:00:00:00:00", "ff:ff:ff:ff:ff:ff:ff:ff", "08:00:2b:01:02:03:04:05"],
       "08:00:2b:01:02:03:04:05",
       COMMON_BAD + ["08:00:2b:01:02:03:04", "08:00:2b:01:02:03:04:05:06", "zz:00:2b:01:02:03:04:05",
                     "08002b01020304"])
values("point", ["(0,0)", "(1.5,-2.5)", "(1e+300,-1e+300)", "(NaN,NaN)", "(Infinity,-Infinity)", "(3,4)", "(-0,0)"],
       ["(0,0)", "(1.5,-2.5)", "(3,4)", "(NaN,NaN)"], "(3,4)",
       COMMON_BAD + ["(1,)", "1,2,3", "(1,2", "(1,2) x", "1,2", "(1e400,0)", "(1,2),(3,4)"])
values("lseg", ["[(0,0),(1,1)]", "[(0,0),(0,0)]", "[(1,2),(3,4)]", "[(-1,5),(2,-3)]", "[(0,0),(Infinity,1)]",
                "[(NaN,0),(1,1)]"],
       ["[(0,0),(1,1)]", "[(0,0),(0,0)]", "[(1,2),(3,4)]", "[(-1,5),(2,-3)]"], "[(1,2),(3,4)]",
       COMMON_BAD + ["[(0,0)]", "[(0,0),(1,1),(2,2)]", "(0,0),(1,1)", "[(0,0),(1,1)"])
values("line", ["{1,-1,0}", "{0,1,-2}", "{1,0,3}", "[(0,0),(1,1)]", "{1,2,NaN}", "{2,-2,0}"],
       ["{1,-1,0}", "{0,1,-2}", "{1,0,3}", "{2,-2,0}"], "{1,-1,0}",
       COMMON_BAD + ["{0,0,1}", "{1,1}", "[(0,0),(0,0)]", "{1,1,1,1}", "{a,b,c}"])
values("box", ["(1,1),(0,0)", "(0,0),(0,0)", "(2,2),(-1,-3)", "(3,4),(1,2)",
               "(Infinity,Infinity),(-Infinity,-Infinity)", "(NaN,1),(0,0)"],
       ["(1,1),(0,0)", "(0,0),(0,0)", "(2,2),(-1,-3)", "(3,4),(1,2)"], "(2,2),(-1,-3)",
       COMMON_BAD + ["(1,1)", "(1,1),(0,0),(2,2)", "((1,1),(0,0)", "(1,1),(0,0) x"])
values("path", ["((0,0),(1,1),(2,0))", "[(0,0),(1,1)]", "((0,0))", "[(0,0),(3,4),(6,0),(3,-4)]",
                "((1,1),(2,2),(3,1))"],
       ["((0,0),(1,1),(2,0))", "[(0,0),(1,1)]", "((0,0))", "[(0,0),(3,4),(6,0),(3,-4)]"], "[(0,0),(1,1)]",
       COMMON_BAD + ["[(0,0),(1,1)", "((0,0),(1,1)]", "[]", "(0,0),(1,1)"])
values("polygon", ["((0,0),(1,1),(2,0))", "((0,0))", "((0,0),(0,1),(1,1),(1,0))", "((0,0),(2,2),(4,0),(2,-2))",
                   "((1,1),(3,3),(5,1))"],
       ["((0,0),(1,1),(2,0))", "((0,0))", "((0,0),(0,1),(1,1),(1,0))", "((1,1),(3,3),(5,1))"],
       "((0,0),(0,1),(1,1),(1,0))",
       COMMON_BAD + ["((0,0),(1,1)", "()", "[(0,0),(1,1)]", "0,0,1"])
values("circle", ["<(0,0),1>", "<(1,2),0>", "<(3,4),5>", "((1,1),2)", "<(0,0),Infinity>", "<(NaN,0),1>"],
       ["<(0,0),1>", "<(1,2),0>", "<(3,4),5>", "((1,1),2)"], "<(3,4),5>",
       COMMON_BAD + ["<(0,0),-1>", "<(0,0)>", "<(0,0),1> x", "<(0,0),1", "1,2,3"])

JSON_OBJ = '{"a":1,"abc":[1,2,{"c":null}],"42":"x"}'
JSON_FULL = ["null", "{}", "[]", JSON_OBJ, '"str"', "1e400",
             '[1,"two",3.0,true,false,null]', '{"a":{"b":{"c":{"d":[1,2,3]}}}}',
             '"\u00e9\u2603\U0001F600"', '{"a":1,"a":2}', "-0", '{"2000-01-01":"12:34:56"}']
JSON_BAD = COMMON_BAD + ["{", '{"a":}', "{'a':1}", "[1,]", '"\\ud83d"', '{"a":1}x', "tru", "[" * 50 + "]" * 50,
                         '"\\u00e9"', "NaN", "01", '"\\u0000"', '{"a" 1}', '"\\x"', "1.", ".1", "-", "[1 2]"]
values("json", JSON_FULL, ["null", JSON_OBJ, '[1,"two",3.0,true,false,null]', '"str"'], JSON_OBJ, JSON_BAD)
values("jsonb", JSON_FULL, ["null", JSON_OBJ, '[1,"two",3.0,true,false,null]', '"str"'], JSON_OBJ, JSON_BAD)
values("jsonpath", ["$", "$.a", "$.a[*] ? (@ > 1)", "strict $.**", "lax $[0 to last]",
                    '$ like_regex "^a" flag "i"', "$.datetime()", "$.a.size()", "1 + 2", '$."key with space"',
                    "$[*].keyvalue()", "$ ? (exists (@.a))", '$.datetime("YYYY-MM-DD")', "$.abc[2].c"],
       ["$", "$.a", "$.a[*] ? (@ > 1)", "strict $.**"], "$.a",
       COMMON_BAD + ["$.", "@", "$[", "$ ? (@ > )", "last", "$.a +", '$ like_regex "("', "$.a.b(",
                     '$ like_regex "a" flag "z"', "$.**{2 to 1}", "$[1,", "strict", "$ ? (@ == 1"])
values("xml", ["<a/>", '<a b="1">text</a>', "plain text", '<?xml version="1.0"?><r><s>1</s></r>',
               "<a><b>1</b><b>2</b></a>", ""],
       ["<a/>", '<a b="1">text</a>', "plain text", "<a><b>1</b><b>2</b></a>"], '<a b="1">text</a>',
       ["<a>", "<a></b>", '<?xml version="2.0"?><a/>', "&bad;", "<a b=1/>", "<!DOCTYPE a><a/>", "<"])
values("tsvector", ["", "a b c", "fat:1A cat:2B,3 sat:4", "'quoted word':1", "a:1,2,3 b:4A", "\u00e9\u2603"],
       ["", "a b c", "fat:1A cat:2B,3 sat:4", "'quoted word':1"], "fat:1A cat:2B,3 sat:4",
       ["a:0", "a:16384", "a:1Z", "'unterminated", "a:", "a:1,", "'", "\\"])
values("tsquery", ["a & b", "a | !b", "a <-> b", "a:*", "!a", "(a | b) & c <2> d", "x:AB", "'quoted'"],
       ["a & b", "a | !b", "a <-> b", "a:*"], "a & b",
       ["&", "a &", "", "a <0> b", "a <16385> b", "!!", "(a", "a b", "a:Z", "a <-1> b"])
values("pg_lsn", ["0/0", "0/1", "FFFFFFFF/FFFFFFFF", "16/B374D848", "1/0"],
       ["0/0", "0/1", "FFFFFFFF/FFFFFFFF", "16/B374D848"], "16/B374D848",
       COMMON_BAD + ["G/0", "1/", "/1", "100000000/0", "1/100000000", "0/0 x", "-1/0"])
SNAP_BAD = COMMON_BAD + ["20:10:", "10:20:30", "0:0:", "10:20:5", "10:20:15,14", "10:20", "10:20:15,15",
                         "10:20:x"]
values("pg_snapshot", ["10:20:10,14,15", "1:1:", "3:3:", "100:200:150"], None, "10:20:10,14,15", SNAP_BAD)
values("txid_snapshot", ["10:20:10,14,15", "1:1:", "3:3:", "100:200:150"], None, "10:20:10,14,15", SNAP_BAD)
values("tid", ["(0,0)", "(0,1)", "(4294967295,65535)", "(1,2)"], None, "(0,1)",
       COMMON_BAD + ["(4294967296,0)", "(0,65536)", "(-1,0)", "(0)", "(0,1,2)", "(0,1) x"])
values("aclitem", ["postgres=arwdDxtm/postgres", "=r/postgres", "postgres=r*w/postgres", "=/postgres"],
       None, "=r/postgres",
       COMMON_BAD + ["nosuchuser=r/postgres", "postgres=q/postgres", "postgres", "=r/nosuchuser", "=r"])
values("int2vector", ["", "1 2 3", "-1 0 32767"], None, "1 2 3", ["1 x", "32768", "1,2", " 1  2 "])
values("oidvector", ["", "23 25", "4294967295 0"], None, "23 25", ["-1", "x", "4294967296", "1,2"])
values("regclass", ["pg_am", "pg_catalog.pg_am", "pg_am_oid_index", "-", "pg_roles", "pg_toast.pg_toast_1255"],
       ["pg_am", "-", "pg_roles", "pg_am_oid_index"], "pg_am",
       COMMON_BAD + ["no_such_table", '"', "a.b.c.d", "pg_catalog.", "1259", "4294967295", '"PG_AM"', "0"])
values("regtype", ["int4", "integer", "character varying(10)", "int4[]", "-", "pg_catalog.text",
                   "double precision", "timestamp(3) with time zone"],
       ["int4", "-", "int4[]", "character varying(10)"], "int4",
       COMMON_BAD + ["no_such_type", "int4[", "varchar(-1)", '"int4"', "int4 x", "23", "setof int4"])
values("regproc", ["int4in", "pg_catalog.textlen", "-", "now"], None, "int4in",
       COMMON_BAD + ["abs", "no_such_function", "int4in(cstring)", "1242"])
values("regprocedure", ["abs(int4)", "int4in(cstring)", "-", "pg_catalog.lower(text)"], None, "abs(int4)",
       COMMON_BAD + ["abs", "abs(no_such_type)", "abs(int4", "no_such_function(int4)", "1242"])
values("regoper", ["||/", "|/", "0"], None, "||/", COMMON_BAD + ["+", "!~", "-", "no_such_op", "551"])
values("regoperator", ["+(int4,int4)", "-(NONE,int4)", "||(text,text)", "0"], None, "+(int4,int4)",
       COMMON_BAD + ["+(int4)", "+(int4,no_such_type)", "+", "-", "551"])
values("regnamespace", ["pg_catalog", "public", "pg_toast", "-"], None, "pg_catalog",
       COMMON_BAD + ["no_such_schema", "11"])
values("regrole", ["postgres", "pg_monitor", "-"], None, "postgres",
       COMMON_BAD + ["no_such_role", "public", "10"])
values("regconfig", ["english", "simple", "pg_catalog.german", "-"], None, "english",
       COMMON_BAD + ["no_such_config", "3748"])
values("regdictionary", ["simple", "english_stem", "-"], None, "simple", COMMON_BAD + ["no_such_dict"])
values("regcollation", ['"C"', '"default"', "ucs_basic", "unicode", "-", '"POSIX"'], None, '"C"',
       COMMON_BAD + ["no_such_collation", "C", "950"])
values("regdatabase", ["postgres", "template1", "-"], None, "postgres", COMMON_BAD + ["no_such_database"])
values("pg_ndistinct", ['[{"attributes": [1, 2], "ndistinct": 4}]'], None, None,
       COMMON_BAD + ['{"1, 2": 4}', "[]", '[{"attributes": [1], "ndistinct": 4}]'])
values("pg_dependencies", ['[{"attributes": [1], "dependency": 2, "degree": 0.5}]'], None, None,
       COMMON_BAD + ["[]", '[{"attributes": [1], "dependency": 1, "degree": 0.5}]'])
# Types that accept no input at all.  NULL is what functions get; the type
# I/O tests check that input is refused.
for _t in ["pg_node_tree", "pg_mcv_list", "pg_brin_bloom_summary", "pg_brin_minmax_multi_summary", "gtsvector"]:
    values(_t, [], [], None, ["", "x", "{}"])
values("_cstring", ["{}", "{10}", "{1,2}", "{-1}", "{abc}", "{2147483647}", "{0}", "{3,1,4}"],
       ["{}", "{10}", "{1,2}", "{-1}"], "{10}", [])

# Ranges and multiranges, written out because their bounds are what matters.
RANGE_BAD = COMMON_BAD + ["(", "[1,2", "1,2)", "[1,2) x", "[,)x", "empty x", "[1,2,3)"]
values("int4range", ["empty", "[1,10)", "(,)", "[1,]", "(,5]", "[-2147483648,2147483647)", "[3,3]", "(3,4)", "[0,1)"],
       ["empty", "[1,10)", "(,)", "[3,3]"], "[1,10)",
       RANGE_BAD + ["[5,1]", "[a,b]", "[1,2147483647]", "( , )", "[ 1 , 2 ]", '["1","2"]'])
values("int8range", ["empty", "[1,10)", "(,)", "[1,]", "(,5]", "[-9223372036854775808,9223372036854775807)", "[3,3]"],
       ["empty", "[1,10)", "(,)", "[3,3]"], "[1,10)",
       RANGE_BAD + ["[5,1]", "[1,9223372036854775807]"])
values("numrange", ["empty", "[1.5,10)", "(,)", "[1.5,]", "(,-2.5]", "[-Infinity,Infinity]", "[0,0]", "(0,0.001)"],
       ["empty", "[1.5,10)", "(,)", "[-Infinity,Infinity]"], "[1.5,10)",
       RANGE_BAD + ["[NaN,1)", "[2,1)", "(0,0)", "[Infinity,1]"])
values("daterange", ["empty", "[2000-01-01,2000-02-01)", "(,)", "[-infinity,infinity]", "[2000-01-01,]",
                     "[2000-01-01,2000-01-01]", "(2000-01-01,2000-01-02)"],
       ["empty", "[2000-01-01,2000-02-01)", "(,)", "[-infinity,infinity]"], "[2000-01-01,2000-02-01)",
       RANGE_BAD + ["[2000-02-01,2000-01-01)", "[5874897-12-31,5874897-12-31]", "[infinity,infinity]"])
values("tsrange", ["empty", '["2000-01-01 00:00:00","2000-01-02 00:00:00")', "(,)", "[-infinity,infinity]",
                   '["2000-01-01 12:00:00",]'],
       ["empty", '["2000-01-01 00:00:00","2000-01-02 00:00:00")', "(,)", "[-infinity,infinity]"],
       '["2000-01-01 00:00:00","2000-01-02 00:00:00")',
       RANGE_BAD + ['["2000-01-02","2000-01-01")'])
values("tstzrange", ["empty", '["2000-01-01 00:00:00+00","2000-01-02 00:00:00+00")', "(,)", "[-infinity,infinity]",
                     '["2000-01-01 12:00:00+05",]'],
       ["empty", '["2000-01-01 00:00:00+00","2000-01-02 00:00:00+00")', "(,)", "[-infinity,infinity]"],
       '["2000-01-01 00:00:00+00","2000-01-02 00:00:00+00")',
       RANGE_BAD + ['["2000-01-02+00","2000-01-01+00")'])
MR_BAD = COMMON_BAD + ["{", "{[1,3)", "{[1,3)} x", "[1,3)", "{[3,1)}", "{[1,3),}", "{,}", "{[1,3) [5,7)}"]
values("int4multirange", ["{}", "{[1,3), [5,7)}", "{(,)}", "{[1,5), [3,8)}", "{empty}", "{[1,2), empty, [10,20)}"],
       ["{}", "{[1,3), [5,7)}", "{(,)}", "{[1,5), [3,8)}"], "{[1,3), [5,7)}", MR_BAD)
values("int8multirange", ["{}", "{[1,3), [5,7)}", "{(,)}", "{[1,5), [3,8)}"], None, "{[1,3), [5,7)}", MR_BAD)
values("nummultirange", ["{}", "{[1.5,3), [5,7.5)}", "{(,)}", "{[-Infinity,0), (0,Infinity]}"], None,
       "{[1.5,3), [5,7.5)}", MR_BAD)
values("datemultirange", ["{}", "{[2000-01-01,2000-02-01), [2000-03-01,2000-04-01)}", "{(,)}",
                          "{[-infinity,2000-01-01), [2001-01-01,infinity]}"], None,
       "{[2000-01-01,2000-02-01), [2000-03-01,2000-04-01)}", MR_BAD)
values("tsmultirange", ["{}", '{["2000-01-01 00:00:00","2000-01-02 00:00:00")}', "{(,)}"], None,
       '{["2000-01-01 00:00:00","2000-01-02 00:00:00")}', MR_BAD)
values("tstzmultirange", ["{}", '{["2000-01-01 00:00:00+00","2000-01-02 00:00:00+00"), ["2000-01-03 00:00:00+00",)}',
                          "{(,)}", "{[-infinity,infinity]}"], None,
       '{["2000-01-01 00:00:00+00","2000-01-02 00:00:00+00"), ["2000-01-03 00:00:00+00",)}', MR_BAD)

# Arrays of the two element types polymorphic functions are tried with, by
# hand; every other array type gets values made from its element's.
values("_int4", ["{}", "{1,2,3}", "{{1,2},{3,4}}", "{NULL,1}", "[0:2]={7,8,9}", "{2147483647,-2147483648}",
                 "{1,1,2,NULL}", "{{{1}}}", "{3,1,2}"],
       ["{}", "{1,2,3}", "{{1,2},{3,4}}", "{NULL,1}"], "{1,2,3}", [])
values("_text", ["{}", "{a,b,c}", "{{a,b},{c,d}}", '{NULL,""}', '{"x y","\u00e9\u2603",abc}', "[2:2]={z}",
                 "{c,a,b,a}"],
       ["{}", "{a,b,c}", "{{a,b},{c,d}}", '{NULL,""}'], "{a,b,c}", [])
ARRAY_BAD = ["", "{", "{1", "{{1},2}", "{1}}", "1", "{1,,2}", "[1:0]={}", "[2147483647:2147483647]={1}",
             "{{1,2},{3}}", "[1:2]={1}", "{1} x", "[0:1]={1,2", "{" * 7 + "1" + "}" * 7, "{NULL", '{"a}']

# The enum the polymorphic anyenum functions are tried with.  Files that
# need it create it first.
ENUM_TYPE = "gen_enum"
ENUM_SQL = "CREATE TYPE gen_enum AS ENUM ('red', 'orange', 'yellow', 'green');"
values(ENUM_TYPE, ["red", "green", "orange"], ["red", "green", "orange"], "orange", ["purple", "", "RED", "red "])

# What a "any" argument gets: values of several types.
ANY_FULL = ["NULL::text", "'1'::int4", "'abc'::text", "'1.5'::numeric", "'{1,2}'::_int4", "'t'::bool",
            "'2000-01-01'::date", "'{\"a\": 1}'::jsonb", "''::text", "'" + MULTIBYTE + "'::text",
            "'untyped'", "ROW(1, 'x'::text)", "'-0'::float8"]
ANY_REDUCED = ["NULL::text", "'1'::int4", "'abc'::text", "'{1,2}'::_int4"]
ANY_BASE = "'1'::int4"
RECORD_FULL = ["NULL::record", "ROW(1, 'abc'::text)", "ROW(NULL::int4, '2.5'::numeric)", "ROW()",
               "ROW('{1,2}'::_int4, ROW(1, 'nested'::text))", "ROW(2, 'abc'::text)"]
RECORD_REDUCED = ["NULL::record", "ROW(1, 'abc'::text)", "ROW(NULL::int4, '2.5'::numeric)", "ROW(2, 'abc'::text)"]
RECORD_BASE = "ROW(1, 'abc'::text)"
AGG_RECORDS = ["ROW(1, 'abc'::text)", "ROW(2, 'abc'::text)", "NULL::record", "ROW(NULL::int4, 'x'::text)",
               "ROW(1, NULL::text)", "ROW(1, 'abc'::text)", "ROW(-1, ''::text)"]

# The typmods tried with types that take one: in casts (length coercion)
# and in type input.
TYPMODS = {
    "bpchar": ["3"], "varchar": ["3"], "bit": ["3"], "varbit": ["3"], "numeric": ["5,2", "3"],
    "time": ["2", "0"], "timetz": ["2"], "timestamp": ["2", "0"], "timestamptz": ["2"], "interval": ["2"],
}

# Window frames with an offset on the aggregated column itself, for types
# whose B-tree opclass has an in_range function: the offset per type.
RANGE_OFFSETS = {
    "int2": "'1'::int2", "int4": "'1'::int4", "int8": "'1'::int8", "float4": "'1.5'::float4",
    "float8": "'1.5'::float8", "numeric": "'1.5'::numeric", "date": "'1 day'::\"interval\"",
    "timestamp": "'1 day'::\"interval\"", "timestamptz": "'1 day'::\"interval\"",
    "time": "'1 hour'::\"interval\"", "timetz": "'1 hour'::\"interval\"", "interval": "'1 day'::\"interval\"",
}

# ---------------------------------------------------------------------------
# What is left out, and why.  Each rule is (name, reason, test); the test
# gets the function's name and its argument type names.  README.md lists the
# same rules; keep them in step.
# ---------------------------------------------------------------------------


def _names(*names):
    s = frozenset(names)
    return lambda name, args: name in s


def _prefix(*prefixes):
    return lambda name, args: name.startswith(prefixes)


FUNCTION_RULES = [
    ("time", "returns the current time, or depends on it (pg_cursor shows when the protocol's portal was made)",
     lambda n, a: n in ("now", "transaction_timestamp", "statement_timestamp", "clock_timestamp", "timeofday",
                        "pg_cursor")
     or (n == "age" and len(a) == 1 and a[0] in ("timestamp", "timestamptz"))),
    ("random", "random values",
     _names("random", "random_normal", "gen_random_uuid", "uuidv4", "uuidv7", "array_sample", "array_shuffle")),
    ("identity", "process and server identity, start and reload times, install paths",
     _names("pg_backend_pid", "pg_postmaster_start_time", "pg_conf_load_time", "inet_client_addr",
            "inet_client_port", "inet_server_addr", "inet_server_port", "pg_current_logfile", "pg_config",
            "pg_show_all_settings", "pg_available_extensions", "pg_available_extension_versions",
            "pg_extension_update_paths")),
    ("server-state", "shared memory, locks, memory contexts, AIO: the live state of the server",
     _names("pg_get_backend_memory_contexts", "pg_get_shmem_allocations", "pg_get_shmem_allocations_numa",
            "pg_get_dsm_registry_allocations", "pg_get_aios", "pg_lock_status", "pg_blocking_pids",
            "pg_safe_snapshot_blocking_pids", "pg_isolation_test_session_is_blocked")),
    ("statistics", "cumulative statistics are updated late and count everything the server did",
     _prefix("pg_stat_", "pg_statio_")),
    ("wal", "positions in the live WAL, which depend on timing; WAL and recovery control",
     lambda n, a: n.startswith(("pg_current_wal_", "pg_last_wal_", "pg_wal_replay_", "pg_walfile_name",
                                "pg_get_wal_replay", "pg_get_wal_summarizer", "pg_control_"))
     or n in ("pg_switch_wal", "pg_create_restore_point", "pg_is_wal_replay_paused", "pg_promote",
              "pg_last_xact_replay_timestamp", "pg_available_wal_summaries", "pg_wal_summary_contents",
              "pg_log_standby_snapshot", "pg_logical_emit_message", "pg_backup_start", "pg_backup_stop")),
    ("waits-signals", "waits, or signals other processes",
     _names("pg_sleep", "pg_sleep_for", "pg_sleep_until", "pg_cancel_backend", "pg_terminate_backend",
            "pg_reload_conf", "pg_rotate_logfile", "pg_log_backend_memory_contexts")),
    ("session-locks", "session-level advisory locks outlive the statement (the xact variants are kept)",
     _names("pg_advisory_lock", "pg_advisory_lock_shared", "pg_advisory_unlock", "pg_advisory_unlock_shared",
            "pg_advisory_unlock_all", "pg_try_advisory_lock", "pg_try_advisory_lock_shared")),
    ("files", "reads or writes files of the server or the client",
     lambda n, a: n.startswith("pg_ls_") or n in ("pg_read_file", "pg_read_binary_file", "pg_stat_file",
                                                  "lo_import", "lo_export")),
    ("replication", "replication slots and origins, logical decoding",
     lambda n, a: n.startswith(("pg_replication_origin_", "pg_logical_slot_", "pg_create_physical_replication",
                                "pg_create_logical_replication", "pg_copy_", "binary_upgrade_"))
     or n in ("pg_drop_replication_slot", "pg_replication_slot_advance", "pg_sync_replication_slots",
              "pg_get_replication_slots", "pg_show_replication_origin_status")),
    ("cluster-changes", "changes the cluster for good: planner statistics of catalogs, collations from the "
                        "operating system, the bootstrap-only pinning switch",
     lambda n, a: n.startswith(("pg_restore_", "pg_clear_")) and n.endswith("_stats")
     or n in ("pg_import_system_collations", "pg_stop_making_pinned_objects")),
    ("sizes", "counts every file in a database or tablespace directory, including the relcache init "
              "file, whose presence depends on timing",
     _names("pg_database_size", "pg_tablespace_size")),
]


def function_rule(name, argnames):
    for rule, _reason, test in FUNCTION_RULES:
        if test(name, argnames):
            return rule
    return None


# Single statements left out: catalog-excluded.tsv beside this file, one
# "reason<TAB>statement" per line.  Filled from probe runs (--probe with
# --record-exclusions): statements that crash the oracle, raise an internal
# error (XX000) or take longer than SLOW_MS.
EXCLUSIONS_FILE = os.path.join(HERE, "catalog-excluded.tsv")
SLOW_MS = 2000
EXCLUDED_STATEMENTS = {}
EXCLUDED_COUNTS = collections.Counter()


def load_exclusions():
    if not os.path.exists(EXCLUSIONS_FILE):
        return
    with open(EXCLUSIONS_FILE, encoding="utf-8") as f:
        for line in f:
            line = line.rstrip("\n")
            if not line or line.startswith("#"):
                continue
            reason, _, sql = line.partition("\t")
            EXCLUDED_STATEMENTS[sql] = reason


def save_exclusions(new):
    """Merge {sql: reason} into the exclusions file, sorted."""
    entries = dict(EXCLUDED_STATEMENTS)
    entries.update(new)
    with open(EXCLUSIONS_FILE, "w", encoding="utf-8", newline="\n") as f:
        f.write("# Statements catalog.py leaves out of the generated tests: reason, a tab, the statement.\n"
                "# Written by catalog.py --probe REPORT --record-exclusions; see README.md.\n")
        for sql, reason in sorted(entries.items(), key=lambda e: (e[1].split(":")[0], e[0])):
            f.write("%s\t%s\n" % (reason, sql))

# Calls written by hand, for functions whose arguments mean something the
# value lists cannot hit by chance: field names, format patterns, encodings,
# privilege names, catalog objects.  name -> argument lists.
TS = "'2024-02-29 12:34:56.789012'::\"timestamp\""
TSTZ = "'2024-02-29 12:34:56.789012+05:30'::timestamptz"
DT = "'2024-02-29'::date"
TM = "'12:34:56.789'::\"time\""
TMTZ = "'12:34:56.789-07'::timetz"
IV = "'1 year 2 mons -3 days 04:05:06.789'::\"interval\""
DATETIMES = [TS, TSTZ, DT, TM, TMTZ, IV, "'infinity'::\"timestamp\"", "'-infinity'::timestamptz",
             "'infinity'::date", "'-infinity'::\"interval\"", "'1999-12-31 23:59:59.5 BC'::\"timestamp\""]
FIELDS = ["century", "day", "decade", "dow", "doy", "epoch", "hour", "isodow", "isoyear", "julian",
          "microseconds", "millennium", "milliseconds", "minute", "month", "quarter", "second", "timezone",
          "timezone_hour", "timezone_minute", "timezone_m", "week", "year", "YEARS", "abc"]
TRUNC_UNITS = ["microseconds", "milliseconds", "second", "minute", "hour", "day", "week", "month", "quarter",
               "year", "decade", "century", "millennium", "abc"]
TS_PATTERNS = ["YYYY-MM-DD HH24:MI:SS.US", "Day, DD Month YYYY", "FMDay FMMonth FMDD", "IYYY-IW-ID", "J",
               "Q RM rm", "HH12:MI AM a.m. pm", "TZ tz OF TZH:TZM", 'YYYY "quoted" DDD', "SSSS SSSSS",
               "FF1 FF2 FF3 FF4 FF5 FF6 MS US", "CC Y,YYY YYY YY Y", "DDTH DDth FMDDth", "WW W", "BC B.C. ad",
               "\\YYYY", "", "MON mon Mon DY dy Dy", "TMMonth TMDay", "FXYYYY", "HH HH12 HH24"]
NUM_PATTERNS = ["999", "9G999D99", "FM999.000", "0000.00", "S999", "999MI", "999PR", "EEEE", "9.99EEEE",
                "RN", "rn", "FMRN", "999TH", "999th", "L999", "99V99", "FM9.9", "PL999", "SG999", "", "9.9.9",
                "B999", "00000000000000000000000000000000000000000.9"]
NUMBERS = ["'1234.5'::\"numeric\"", "'-0.005'::\"numeric\"", "'-1234'::int4", "'9223372036854775807'::int8",
           "'1.5e10'::float8", "'-2.5'::float4", "'NaN'::\"numeric\"", "'Infinity'::float8", "'0'::int8",
           "'3999'::int4", "'4000'::int4", "'1e-20'::\"numeric\""]
ZONES = ["UTC", "America/New_York", "+05:30", "-03", "PST", "Europe/Amsterdam", "no/such", "EST5EDT", "UTC+3",
         "<+0330>-03:30", ""]
ENCODINGS = ["UTF8", "LATIN1", "SQL_ASCII", "EUC_JP", "WIN1252", "GB18030", "no_such"]


def _q(s, t="text"):
    return "%s::%s" % (lit(s), t)


HAND_CALLS = collections.OrderedDict()


def hand(name, *calls):
    HAND_CALLS.setdefault(name, []).extend(calls)


for _f in FIELDS:
    for _v in DATETIMES:
        hand("date_part", "%s, %s" % (_q(_f), _v))
        hand("extract", "%s, %s" % (_q(_f), _v))
for _u in TRUNC_UNITS:
    for _v in [TS, TSTZ, IV, "'infinity'::\"timestamp\"", "'-infinity'::\"interval\""]:
        hand("date_trunc", "%s, %s" % (_q(_u), _v))
    hand("date_trunc", "%s, %s, %s" % (_q(_u), TSTZ, _q("America/New_York")))
for _p in TS_PATTERNS:
    for _v in [TS, TSTZ, IV, "'0001-01-01 00:00:00 BC'::\"timestamp\""]:
        hand("to_char", "%s, %s" % (_v, _q(_p)))
for _p in NUM_PATTERNS:
    for _v in NUMBERS:
        hand("to_char", "%s, %s" % (_v, _q(_p)))
for _a, _b in [("1,234.5", "9G999D9"), ("-12.3", "S99.9"), ("12-", "99MI"), ("<12>", "99PR"),
               ("1.2e3", "9.9EEEE"), ("XIV", "RN"), ("abc", "999"), ("", "999"), ("$1,234", "L9G999"),
               ("1234", "9,999"), ("12.34", "99V99"), ("123456789012345678901234567890", "9" * 30)]:
    hand("to_number", "%s, %s" % (_q(_a), _q(_b)))
for _a, _b in [("2000-01-01", "YYYY-MM-DD"), ("01 Jan 2000", "DD Mon YYYY"), ("2000 366", "YYYY DDD"),
               ("2451545", "J"), ("20000101", "YYYYMMDD"), ("2000-02-30", "YYYY-MM-DD"), ("", "YYYY"),
               ("99", "YY"), ("2000-01-01 BC", "YYYY-MM-DD BC"), ("2020 53 7", "IYYY IW ID"),
               ("2000-01-01", "FXYYYY MM DD"), ("15 Mar 2001", "DD TMMon YYYY"), ("1 2", "MM DD")]:
    hand("to_date", "%s, %s" % (_q(_a), _q(_b)))
    hand("to_timestamp", "%s, %s" % (_q(_a), _q(_b)))
for _a, _b in [("2000-01-01 12:34:56.789", "YYYY-MM-DD HH24:MI:SS.MS"),
               ("2000-01-01 12:34 +05:30", "YYYY-MM-DD HH24:MI TZH:TZM"), ("1 PM", "HH AM"),
               ("2000-01-01 25:00", "YYYY-MM-DD HH24:MI"), ("2000-01-01 12:00 EST", "YYYY-MM-DD HH24:MI TZ"),
               ("1234567", "US"), ("2000-01-01 12:00:00.1234567", "YYYY-MM-DD HH24:MI:SS.FF6")]:
    hand("to_timestamp", "%s, %s" % (_q(_a), _q(_b)))
for _z in ZONES:
    for _v in [TS, TSTZ, TMTZ, "'infinity'::timestamptz"]:
        hand("timezone", "%s, %s" % (_q(_z), _v))
    hand("timezone", "%s, %s" % (IV.replace(IV, "'-03:30'::\"interval\""), TS))
hand("format", "%s, 'a'::text, 'b c'::text, NULL::text" % _q("%s|%I|%L|%%"),
     "%s, 'x'::text, 'y'::text" % _q("%1$s %1$I %2$L"), "%s, 'ab'::text, 'cd'::text" % _q("%-10s|%10s"),
     "%s, '6'::int4, 'x'::text" % _q("%*s|"), "%s, '6'::int4, 'x'::text" % _q("%-*s|"),
     "%s, 'a'::text" % _q("%3$s"), "%s, 'a'::text" % _q("%z"), _q("%s"), "NULL::text",
     "%s, NULL::text" % _q("%I"), "%s, %s" % (_q("%L"), _q("it's")), "%s, VARIADIC '{a,b}'::_text" % _q("%s %s"),
     "%s, '-2147483648'::int4, 'x'::text" % _q("%*s"), "%s, 'x'::text" % _q("%2147483648$s"),
     "%s, '{1,2}'::_int4, ROW(1, 'x'::text)" % _q("%s %L"))
for _f in ["hex", "base64", "escape", "base64url", "base32hex", "HEX", "no_such"]:
    hand("encode", "'\\xdeadbeef00ff'::bytea, %s" % _q(_f))
    hand("encode", "'\\x'::bytea, %s" % _q(_f))
for _a, _f in [("ZGVhZGJlZWY=", "base64"), ("ZGVhZGJlZWY", "base64"), ("deadbeef", "hex"), ("dead beef", "hex"),
               ("deadbee", "hex"), ("\\001x\\\\", "escape"), ("ZGVhZA", "base64url"), ("ZGVh-_", "base64url"),
               ("CPNMUOJ1", "base32hex"), ("cpnmuoj1", "base32hex"), ("CPNMUOJ", "base32hex"), ("abc", "hex"),
               ("a===", "base64"), ("", "base64")]:
    hand("decode", "%s, %s" % (_q(_a), _q(_f)))
for _e in ENCODINGS:
    hand("convert_to", "%s, %s" % (_q(MULTIBYTE), _q(_e, "name")))
    hand("convert_to", "%s, %s" % (_q("abc"), _q(_e, "name")))
    hand("convert_from", "'\\xe9e8ff'::bytea, %s" % _q(_e, "name"))
    hand("convert_from", "'\\xc3a9'::bytea, %s" % _q(_e, "name"))
    hand("convert", "'\\xc3a9'::bytea, 'UTF8'::name, %s" % _q(_e, "name"))
    hand("convert", "'\\xe9'::bytea, %s, 'UTF8'::name" % _q(_e, "name"))
for _fn, _obj, _privs in [
        ("has_table_privilege", "pg_am", ["SELECT", "select, UPDATE WITH GRANT OPTION", "DELETE", "MAINTAIN", "NOPE"]),
        ("has_any_column_privilege", "pg_am", ["SELECT", "INSERT", "REFERENCES WITH GRANT OPTION", "DELETE"]),
        ("has_database_privilege", "postgres", ["CONNECT", "CREATE, TEMP", "TEMPORARY", "USAGE"]),
        ("has_function_privilege", "abs(int4)", ["EXECUTE", "execute with grant option", "USAGE"]),
        ("has_language_privilege", "plpgsql", ["USAGE", "USAGE WITH GRANT OPTION", "EXECUTE"]),
        ("has_schema_privilege", "pg_catalog", ["USAGE", "CREATE", "CREATE, USAGE", "SELECT"]),
        ("has_tablespace_privilege", "pg_default", ["CREATE", "USAGE"]),
        ("has_type_privilege", "int4[]", ["USAGE", "USAGE WITH GRANT OPTION", "SELECT"]),
        ("has_parameter_privilege", "work_mem", ["SET", "ALTER SYSTEM", "SET, ALTER SYSTEM", "USAGE"]),
        ("has_sequence_privilege", "pg_am", ["USAGE", "SELECT"]),
        ("has_foreign_data_wrapper_privilege", "no_such_fdw", ["USAGE"]),
        ("has_server_privilege", "no_such_server", ["USAGE"])]:
    for _pr in _privs:
        hand(_fn, "%s, %s" % (_q(_obj), _q(_pr)))
        for _u in ["postgres", "pg_monitor", "no_such_role", "public"]:
            hand(_fn, "%s, %s, %s" % (_q(_u, "name"), _q(_obj), _q(_pr)))
for _pr in ["SELECT", "UPDATE", "INSERT, REFERENCES", "DELETE"]:
    for _col in [_q("amname"), _q("no_such_column"), "'1'::int2", "'-1'::int2", "'100'::int2"]:
        hand("has_column_privilege", "%s, %s, %s" % (_q("pg_am"), _col, _q(_pr)))
        hand("has_column_privilege", "%s, %s, %s, %s" % (_q("pg_monitor", "name"), _q("pg_am"), _col, _q(_pr)))
hand("has_largeobject_privilege", "'0'::oid, 'SELECT'::text", "'postgres'::name, '0'::oid, 'UPDATE'::text")
for _a, _b, _m in [("postgres", "pg_monitor", "MEMBER"), ("pg_monitor", "pg_read_all_settings", "USAGE"),
                   ("pg_monitor", "pg_read_all_settings", "SET"), ("postgres", "no_such_role", "MEMBER"),
                   ("pg_monitor", "postgres", "member WITH ADMIN OPTION"), ("postgres", "pg_monitor", "BOGUS")]:
    hand("pg_has_role", "%s, %s, %s" % (_q(_a, "name"), _q(_b, "name"), _q(_m)))
    hand("pg_has_role", "%s, %s" % (_q(_b, "name"), _q(_m)))
hand("current_setting", _q("work_mem"), _q("no.such"), "%s, 't'::bool" % _q("no.such"), _q("server_version_num"),
     _q("TimeZone"), _q("DateStyle"), _q("search_path"), "%s, 'f'::bool" % _q("no_such_setting"), _q(""))
hand("set_config", "'work_mem'::text, '1MB'::text, 't'::bool", "'my.var'::text, 'x'::text, 't'::bool",
     "'work_mem'::text, 'bogus'::text, 't'::bool", "'no_such'::text, '1'::text, 't'::bool",
     "'transaction_read_only'::text, 'on'::text, 't'::bool", "'search_path'::text, 'pg_catalog, x'::text, 't'::bool",
     "'TimeZone'::text, 'America/New_York'::text, 't'::bool", "'my.var'::text, NULL::text, 't'::bool",
     "'DateStyle'::text, 'German, DMY'::text, 't'::bool")
for _v, _t in [("1", "int4"), ("x", "int4"), ("{1,2}", "int4[]"), ("[1,2)", "int4range"), ("abc", "varchar(2)"),
               ("1", "no_such_type"), ("12.345", "numeric(4,2)"), ("2000-13-01", "date"), ("{", "json"),
               ("1", "int4 x"), ("99999", "int2"), ("abc", "regclass"), ("{a}", "int4[]"), ("1", "")]:
    hand("pg_input_is_valid", "%s, %s" % (_q(_v), _q(_t)))
    hand("pg_input_error_info", "%s, %s" % (_q(_v), _q(_t)))
hand("to_regclass", _q("pg_am"), _q("pg_catalog.pg_roles"), _q("no.such.thing.here"))
hand("to_regtype", _q("int4[]"), _q("varchar(10)"), _q("timestamp(3) with time zone"), _q("no_such"), _q("int4 x"))
hand("to_regtypemod", _q("varchar(10)"), _q("numeric(5,2)"), _q("int4"), _q("interval second(3)"), _q("bit(0)"))
hand("to_regproc", _q("abs"), _q("int4in"))
hand("to_regprocedure", _q("abs(int4)"), _q("abs(no_such)"))
hand("to_regoper", _q("||/"), _q("+"))
hand("to_regoperator", _q("+(int4,int4)"), _q("-(none,int4)"))
hand("to_regnamespace", _q("pg_catalog"), _q("PG_CATALOG"))
hand("to_regrole", _q("postgres"), _q("pg_monitor"), _q("public"))
hand("to_regcollation", _q("C"), _q("ucs_basic"), _q("en-x-icu"))
hand("to_regdatabase", _q("postgres"), _q("template0"))
for _o, _m in [(1043, "14"), (1700, "655366"), (1700, "-1"), (1184, "3"), (1186, "2147418114"), (1186, "-65536"),
               (1560, "3"), (0, "NULL::int4"), (23, "NULL::int4"), (1007, "NULL::int4"), (1042, "5"), (1083, "7"),
               (4294967295, "NULL::int4"), (1015, "14")]:
    hand("format_type", "'%d'::oid, %s" % (_o, _m if _m.startswith("NULL") else "'%s'::int4" % _m))
hand("pg_get_viewdef", "'pg_roles'::regclass", "'pg_roles'::regclass, 't'::bool", "'pg_roles'::regclass, '40'::int4",
     "'pg_stat_activity'::regclass", _q("pg_catalog.pg_roles"), "'pg_am'::regclass")
hand("pg_get_indexdef", "'pg_am_oid_index'::regclass", "'pg_class_relname_nsp_index'::regclass, '2'::int4, 't'::bool",
     "'pg_class_relname_nsp_index'::regclass, '3'::int4, 'f'::bool")
hand("pg_get_functiondef", "'abs(int4)'::regprocedure", "'pg_get_keywords()'::regprocedure",
     "'information_schema._pg_expandarray(anyarray)'::regprocedure", "'pg_catalog.sum(int4)'::regprocedure",
     "'ts_debug(regconfig,text)'::regprocedure")
for _f in ["pg_get_function_arguments", "pg_get_function_identity_arguments", "pg_get_function_result",
           "pg_get_function_sqlbody"]:
    hand(_f, "'generate_series(int4,int4)'::regprocedure", "'json_populate_record(anyelement,json,bool)'::regprocedure",
         "'ts_debug(regconfig,text)'::regprocedure", "'make_interval(int4,int4,int4,int4,int4,int4,float8)'::regprocedure")
hand("pg_get_function_arg_default", "'make_interval(int4,int4,int4,int4,int4,int4,float8)'::regprocedure, '3'::int4",
     "'make_interval(int4,int4,int4,int4,int4,int4,float8)'::regprocedure, '7'::int4")
hand("pg_get_ruledef", "(SELECT oid FROM pg_rewrite WHERE ev_class = 'pg_roles'::regclass)",
     "(SELECT oid FROM pg_rewrite WHERE ev_class = 'pg_settings'::regclass ORDER BY oid LIMIT 1), 't'::bool")
hand("pg_get_constraintdef", "(SELECT min(oid) FROM pg_constraint)")
hand("obj_description", "'pg_am'::regclass, 'pg_class'::name", "'abs(int4)'::regprocedure",
     "'int4'::regtype, 'pg_type'::name")
hand("shobj_description", "'postgres'::regdatabase, 'pg_database'::name", "'pg_default'::text::regclass, 'x'::name")
hand("col_description", "'pg_am'::regclass, '1'::int4")
hand("pg_describe_object", "'pg_class'::regclass, 'pg_am'::regclass, '0'::int4",
     "'pg_class'::regclass, 'pg_am'::regclass, '2'::int4", "'pg_proc'::regclass, 'abs(int4)'::regprocedure, '0'::int4",
     "'pg_type'::regclass, 'int4'::regtype, '0'::int4", "'pg_namespace'::regclass, 'pg_catalog'::regnamespace, '0'::int4")
for _f in ["pg_identify_object", "pg_identify_object_as_address"]:
    hand(_f, "'pg_class'::regclass, 'pg_am'::regclass, '0'::int4", "'pg_proc'::regclass, 'abs(int4)'::regprocedure, '0'::int4",
         "'pg_type'::regclass, 'int4[]'::regtype, '0'::int4", "'pg_class'::regclass, 'pg_am'::regclass, '3'::int4")
for _t, _n, _a in [("table", "{pg_catalog,pg_am}", "{}"), ("function", "{abs}", "{int4}"), ("type", "{int4}", "{}"),
                   ("schema", "{pg_catalog}", "{}"), ("operator", "{+}", "{int4,int4}"), ("no such", "{x}", "{}"),
                   ("table", "{a,b,c,d}", "{}"), ("cast", "{int4}", "{int8}"), ("role", "{postgres}", "{}")]:
    hand("pg_get_object_address", "%s, %s, %s" % (_q(_t), _q(_n, "_text"), _q(_a, "_text")))
for _v in ["1 kB", "10MB", "1.5 GB", "-1 TB", "1 PB", "1 bytes", "1 B", "abc", "9223372036854775807 kB", " 1e3 kB ",
           "1 kb", "1.5", ".5 MB", "1 KiB"]:
    hand("pg_size_bytes", _q(_v))
for _a, _b, _c in [("15 minutes", "2020-02-11 15:44:17", "2001-01-01"), ("1 month", "2020-02-11", "2001-01-01"),
                   ("0", "2020-02-11", "2001-01-01"), ("-1 hour", "2020-02-11 15:44:17", "2001-01-01"),
                   ("1 day", "infinity", "2001-01-01"), ("1 microsecond", "294276-12-31", "4713-01-01 BC")]:
    hand("date_bin", "'%s'::\"interval\", '%s'::\"timestamp\", '%s'::\"timestamp\"" % (_a, _b, _c))
    hand("date_bin", "'%s'::\"interval\", '%s'::timestamptz, '%s'::timestamptz" % (_a, _b, _c))
for _f in ["NFC", "NFD", "NFKC", "NFKD", "nfc", "bogus"]:
    for _v in ["\u00e9", "e\u0301", "\ufb01", MULTIBYTE]:
        hand("normalize", "%s, %s" % (_q(_v), _q(_f)))
        hand("is_normalized", "%s, %s" % (_q(_v), _q(_f)))
for _v in ["\\0041", "d\\u0061t\\U00000061", "\\+000041", "bad\\x", "\\D800", "\\\\", "\\u00"]:
    hand("unistr", _q(_v))

# The populate functions want a row type: pg_am's.  A hand-written call
# that starts with SELECT is a whole statement.
AM_JSON = ['{"oid": 7, "amname": "x", "amtype": "i", "amhandler": "int4in"}', '{"oid": "x"}', '{"amname": [1, 2]}',
           '{"oid": 4294967296}', '{}', '{"amtype": "ab"}', '{"amname": {"a": 1}, "extra": 1}']
for _j in AM_JSON:
    for _t in ["json", "jsonb"]:
        _arr = "[%s, %s]" % (_j, AM_JSON[0])
        hand(_t + "_populate_record", "NULL::pg_am, %s" % _q(_j, '"%s"' % _t if _t == "json" else _t))
        hand(_t + "_populate_record", "ROW(1, 'base', 'int4in', 't')::pg_am, %s" % _q(_j, '"%s"' % _t if _t == "json" else _t))
        hand(_t + "_populate_recordset", "NULL::pg_am, %s" % _q(_arr, '"%s"' % _t if _t == "json" else _t))
    hand("jsonb_populate_record_valid", "NULL::pg_am, %s" % _q(_j, "jsonb"))
for _t in ["json", "jsonb"]:
    _tq = '"%s"' % _t if _t == "json" else _t
    for _j in ['{"a":1,"b":"x","c":[1,2],"d":{"e":null}}', '{"a":"x"}', '{"c":"{1,2}"}', '{}', '[]', '1']:
        hand(_t + "_to_record", "SELECT * FROM pg_catalog.%s_to_record(%s) AS x(a int4, b text, c int4[], d jsonb);"
             % (_t, _q(_j, _tq)))
        hand(_t + "_to_recordset", "SELECT * FROM pg_catalog.%s_to_recordset(%s) AS x(a int4, b text, c int4[], d jsonb);"
             % (_t, _q("[%s, %s]" % (_j, _j), _tq)))

# Arguments fixed to particular values whatever the type list says:
# (function name, argument position) -> values.
ARGUMENT_OVERRIDES = {
    # is_local true: the setting ends with the statement's transaction.
    ("set_config", 2): ["'t'::bool"],
}

PSEUDO_SKIP = {"internal", "cstring", "trigger", "event_trigger", "language_handler", "fdw_handler",
               "index_am_handler", "table_am_handler", "tsm_handler", "pg_ddl_command", "unknown", "void",
               "opaque"}

FAM1 = {"anyelement": "E", "anynonarray": "E", "anyarray": "A", "anyenum": "E", "anyrange": "R",
        "anymultirange": "M"}
FAM2 = {"anycompatible": "E", "anycompatiblenonarray": "E", "anycompatiblearray": "A",
        "anycompatiblerange": "R", "anycompatiblemultirange": "M"}

CATEGORY_WORDS = {
    "A": "array", "B": "bool", "C": "composite", "D": "datetime", "E": "enum", "G": "geometric",
    "I": "network", "N": "numeric", "P": "polymorphic", "R": "range", "S": "string", "T": "interval",
    "U": "misc", "V": "bitstring", "X": "unknown", "Z": "internal",
}

# ---------------------------------------------------------------------------
# The throwaway oracle.
# ---------------------------------------------------------------------------


class Oracle:
    def __init__(self, prefix):
        self.prefix = prefix
        self.dir = None
        self.started = False

    def bin(self, name):
        return os.path.join(self.prefix, "bin", name)

    def __enter__(self):
        # A short path: the Unix socket lives here, and its path is limited
        # to about 100 bytes.
        self.dir = tempfile.mkdtemp(prefix="gen", dir="/tmp")
        data = os.path.join(self.dir, "data")
        subprocess.run([self.bin("initdb"), "-D", data, "--username=postgres", "--auth=trust",
                        "--encoding=UTF8", "--locale=C", "--no-sync"],
                       check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        with open(os.path.join(data, "postgresql.conf"), "a") as f:
            f.write("\nlisten_addresses = ''\nunix_socket_directories = '%s'\nport = 5432\n"
                    "fsync = off\nautovacuum = off\nmax_connections = 40\nshared_buffers = 128MB\n"
                    "timezone = 'UTC'\ndatestyle = 'iso, mdy'\n" % self.dir)
        subprocess.run([self.bin("pg_ctl"), "-D", data, "-l", os.path.join(self.dir, "log"), "-w", "start"],
                       check=True, stdout=subprocess.DEVNULL)
        self.started = True
        return self

    def __exit__(self, *exc):
        try:
            if self.started:
                subprocess.run([self.bin("pg_ctl"), "-D", os.path.join(self.dir, "data"), "-m", "immediate",
                                "-w", "stop"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        finally:
            shutil.rmtree(self.dir, ignore_errors=True)
        return False

    def psql_args(self):
        return [self.bin("psql"), "-X", "-A", "-t", "-q", "-F", "\t", "-h", self.dir, "-p", "5432",
                "-U", "postgres", "-d", "postgres"]

    def json(self, sql):
        """Rows of a query, as a list of dicts."""
        q = "SELECT coalesce(json_agg(row_to_json(q)), '[]') FROM (%s) q" % sql
        r = subprocess.run(self.psql_args() + ["-v", "ON_ERROR_STOP=1", "-c", q],
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        if r.returncode != 0:
            raise RuntimeError("query failed: %s\n%s" % (r.stderr.decode("utf-8", "replace"), sql[:2000]))
        return json.loads(r.stdout.decode("utf-8"))


# ---------------------------------------------------------------------------
# SQL text.
# ---------------------------------------------------------------------------


class Catalog:
    def __init__(self, oracle):
        self.oracle = oracle
        types = oracle.json(
            "SELECT t.oid::int8 AS oid, t.typname, quote_ident(t.typname) AS qname, t.typtype, t.typcategory, "
            "t.typelem::int8 AS typelem, t.typarray::int8 AS typarray, t.typinput::oid::int8 AS typinput, t.typsend::text AS typsend, t.typisdefined, "
            "(SELECT r.rngsubtype::int8 FROM pg_range r WHERE r.rngtypid = t.oid) AS rngsubtype, "
            "(SELECT r.rngmultitypid::int8 FROM pg_range r WHERE r.rngtypid = t.oid) AS rngmulti, "
            "(SELECT r.rngtypid::int8 FROM pg_range r WHERE r.rngmultitypid = t.oid) AS multirng, "
            "EXISTS (SELECT 1 FROM pg_operator o WHERE o.oprname = '=' AND o.oprleft = t.oid "
            "AND o.oprright = t.oid) AS has_eq "
            "FROM pg_type t WHERE t.typnamespace = 'pg_catalog'::regnamespace ORDER BY t.oid")
        self.types = {t["oid"]: t for t in types}
        self.by_name = {t["typname"]: t for t in types}
        self.procs = oracle.json(
            "SELECT p.oid::int8 AS oid, p.proname, quote_ident(p.proname) AS qname, p.prokind, p.proretset, "
            "p.prorettype::int8 AS prorettype, p.proargtypes::oid[]::int8[] AS args, "
            "p.provariadic::int8 AS provariadic, p.pronargdefaults "
            "FROM pg_proc p WHERE p.pronamespace = 'pg_catalog'::regnamespace ORDER BY p.proname, p.oid")
        self.operators = oracle.json(
            "SELECT o.oid::int8 AS oid, o.oprname, o.oprkind, o.oprleft::int8 AS oprleft, o.oprright::int8 AS oprright "
            "FROM pg_operator o WHERE o.oprnamespace = 'pg_catalog'::regnamespace "
            "ORDER BY o.oprname, o.oprleft, o.oprright, o.oid")
        self.casts = oracle.json(
            "SELECT c.castsource::int8 AS castsource, c.casttarget::int8 AS casttarget, c.castcontext, c.castmethod "
            "FROM pg_cast c "
            "ORDER BY c.castsource, c.casttarget")
        self.aggs = oracle.json(
            "SELECT a.aggfnoid::oid::int8 AS oid, a.aggkind, a.aggnumdirectargs FROM pg_aggregate a ORDER BY 1")
        # An enum to resolve anyenum with: not in the catalog, made by the
        # files that need it.
        self.enum = {"oid": -1, "typname": ENUM_TYPE, "qname": ENUM_TYPE, "typtype": "e", "typcategory": "E",
                     "typelem": 0, "typarray": 0, "typinput": 1, "typsend": "enum_send", "has_eq": True,
                     "rngsubtype": None, "rngmulti": None, "multirng": None}
        self.by_name[ENUM_TYPE] = self.enum
        self.derive_arrays()
        self.check_values()

    def name(self, oid):
        return self.types[oid]["typname"]

    def derive_arrays(self):
        """Values for every array type whose element has values, made by the oracle."""
        exprs = []
        for t in sorted(self.types.values(), key=lambda t: t["typname"]):
            if t["typcategory"] != "A" or t["typelem"] == 0 or t["typname"] in VALUES:
                continue
            if t["typname"] in ("int2vector", "oidvector"):
                continue
            elem = self.types.get(t["typelem"])
            if elem is None or elem["typname"] not in VALUES:
                continue
            full = [v for v in VALUES[elem["typname"]]["full"]]
            if len(full) < 2:
                continue
            e1 = "%s::%s" % (lit(full[0]), elem["qname"])
            e2 = "%s::%s" % (lit(full[1]), elem["qname"])
            exprs.append((t["typname"],
                          "SELECT ARRAY[%s, %s]::text AS a, ARRAY[[%s], [%s]]::text AS b, "
                          "ARRAY[NULL, %s]::text AS c" % (e1, e2, e1, e2, e1)))
        if not exprs:
            return
        rows = self.oracle.json(" UNION ALL ".join(
            "SELECT %s AS t, * FROM (%s) s" % (lit(n), q) for n, q in exprs))
        for r in rows:
            values(r["t"], ["{}", r["a"], r["b"], r["c"], "[0:1]=" + r["a"]], ["{}", r["a"], r["c"]],
                   r["a"], [])

    def check_values(self):
        """Every `full`, `reduced` and `base` value must be valid input."""
        checks = []
        for typname in sorted(VALUES):
            if typname == ENUM_TYPE or typname not in self.by_name:
                continue
            v = VALUES[typname]
            for s in sorted(set(v["full"]) | set(v["reduced"]) | ({v["base"]} if v["base"] else set())):
                checks.append("SELECT %s AS t, %s AS v WHERE NOT pg_input_is_valid(%s, %s)"
                              % (lit(typname), lit(s), lit(s), lit("pg_catalog." + self.by_name[typname]["qname"])))
        bad = []
        for i in range(0, len(checks), 200):
            bad += self.oracle.json(" UNION ALL ".join(checks[i:i + 200]))
        if bad:
            for b in bad:
                print("not valid input for %s: %r" % (b["t"], b["v"]), file=sys.stderr)
            sys.exit("fix the value lists in catalog.py")
        for typname, v in VALUES.items():
            for s in v["reduced"]:
                if s not in v["full"]:
                    sys.exit("%s: %r is in reduced but not in full" % (typname, s))


# ---------------------------------------------------------------------------
# Argument values for a concrete type.
# ---------------------------------------------------------------------------


class Arg:
    """The values one argument position is tried with."""

    def __init__(self, full, reduced, base, needs=()):
        self.full = full
        self.reduced = reduced
        self.base = base
        self.needs = tuple(needs)


def typed(s, qname):
    return "NULL::%s" % qname if s is None else "%s::%s" % (lit(s), qname)


def arg_for_type(cat, typname):
    """Arg for a concrete type name, or None if there are no values for it."""
    if typname == "any":
        return Arg(ANY_FULL, ANY_REDUCED, ANY_BASE)
    if typname == "record":
        return Arg(RECORD_FULL, RECORD_REDUCED, RECORD_BASE)
    if typname not in VALUES or typname not in cat.by_name:
        return None
    t = cat.by_name[typname]
    v = VALUES[typname]
    q = t["qname"]
    needs = (ENUM_SQL,) if typname == ENUM_TYPE else ()
    full = [typed(None, q)] + [typed(s, q) for s in v["full"]]
    reduced = [typed(None, q)] + [typed(s, q) for s in v["reduced"]]
    base = typed(v["base"], q)
    return Arg(full, reduced, base, needs)


def elem_types_for(roles, family):
    """Element types to try a polymorphic family with, given the roles its arguments play."""
    if family == 1 and "enum" in roles:
        return [ENUM_TYPE]
    if "R" in roles or "M" in roles:
        return ["int4", "timestamptz"] if family == 1 else ["int4"]
    return ["int4", "text"]


def concrete(cat, elem, role):
    t = cat.by_name[elem]
    if role == "E":
        return elem
    if role == "A":
        return cat.types[t["typarray"]]["typname"] if t["typarray"] else None
    rng = {"int4": "int4range", "int8": "int8range", "numeric": "numrange", "date": "daterange",
           "timestamp": "tsrange", "timestamptz": "tstzrange"}.get(elem)
    if role == "R":
        return rng
    if role == "M":
        return cat.types[cat.by_name[rng]["rngmulti"]]["typname"] if rng else None
    return None


def instantiate(cat, argnames):
    """Concrete argument type lists for a list of declared argument type names.

    Returns a list of (label, [typname, ...]); empty if not callable."""
    roles1 = set()
    roles2 = set()
    n2 = 0
    for a in argnames:
        if a in FAM1:
            roles1.add("enum" if a == "anyenum" else FAM1[a])
        if a in FAM2:
            roles2.add(FAM2[a])
            n2 += 1
    choices1 = elem_types_for(roles1, 1) if roles1 else [None]
    choices2 = elem_types_for(roles2, 2) if roles2 else [None]
    out = []
    for e1 in choices1:
        for e2 in choices2:
            mixes = [False]
            if e2 == "int4" and n2 >= 2 and not ("R" in roles2 or "M" in roles2):
                mixes.append(True)
            for mix in mixes:
                types = []
                seen2 = 0
                ok = True
                for a in argnames:
                    if a in FAM1:
                        c = concrete(cat, e1, "E" if a == "anyenum" else FAM1[a])
                    elif a in FAM2:
                        el = "numeric" if (mix and seen2 > 0) else e2
                        seen2 += 1
                        c = concrete(cat, el, FAM2[a])
                    else:
                        c = a
                    if c is None:
                        ok = False
                        break
                    types.append(c)
                if ok:
                    label = "/".join(x for x in (e1, e2, "mixed" if mix else None) if x)
                    out.append((label, types))
    return out


def calls_for(args, full_upto=3):
    """Argument lists (lists of SQL expressions) for one call shape."""
    n = len(args)
    if n == 0:
        return [[]]
    if n == 1:
        return [[v] for v in args[0].full]
    if n == 2:
        return [[a, b] for a in args[0].reduced for b in args[1].reduced]
    out = []
    seen = set()
    base = [a.base for a in args]
    for i, a in enumerate(args):
        vals = a.full if n <= full_upto else a.reduced
        for v in vals:
            call = base[:i] + [v] + base[i + 1:]
            key = tuple(call)
            if key not in seen:
                seen.add(key)
                out.append(call)
    nulls = [a.full[0] for a in args]
    if tuple(nulls) not in seen:
        out.append(nulls)
    return out


# ---------------------------------------------------------------------------
# Units: a run of statements that belongs together (one function, one cast,
# one type), with the setup statements it needs.  Files are made of units.
# ---------------------------------------------------------------------------


class Unit:
    def __init__(self, group, key, title):
        self.group = group      # category word, for the file name
        self.key = key          # sort key
        self.title = title      # for the file's header
        self.statements = []    # list of (directives, sql)
        self.needs = []         # setup statements

    def add(self, sql, directives=()):
        reason = EXCLUDED_STATEMENTS.get(sql)
        if reason is not None:
            if not directives:
                EXCLUDED_COUNTS[reason.split(":")[0]] += 1
            return
        self.statements.append((tuple(directives), sql))

    def need(self, sql):
        if sql not in self.needs:
            self.needs.append(sql)


class Stats:
    def __init__(self):
        self.counts = collections.Counter()
        self.excluded = collections.Counter()
        self.skipped = collections.Counter()


def gen_functions(cat, stats):
    units = []
    aggs = {a["oid"] for a in cat.aggs}
    for p in cat.procs:
        if p["prokind"] != "f" or p["oid"] in aggs:
            continue
        argnames = [cat.name(a) for a in p["args"]]
        rule = function_rule(p["proname"], argnames)
        if rule:
            stats.excluded["function:" + rule] += 1
            continue
        bad = [a for a in argnames if a in PSEUDO_SKIP]
        ret = cat.name(p["prorettype"])
        if bad or ret in ("internal", "trigger", "event_trigger", "language_handler", "fdw_handler",
                          "index_am_handler", "table_am_handler", "tsm_handler", "pg_ddl_command"):
            stats.skipped["function: pseudo-type argument or result (%s)" % (bad[0] if bad else ret)] += 1
            continue
        insts = instantiate(cat, argnames)
        if not insts:
            stats.skipped["function: polymorphism not resolvable"] += 1
            continue
        first = cat.by_name.get(argnames[0]) if argnames else None
        group = "noargs" if not argnames else CATEGORY_WORDS[first["typcategory"]] if first else "polymorphic"
        unit = Unit(group, (p["proname"], p["oid"]), "%s(%s)" % (p["proname"], ", ".join(argnames)))
        variadic = p["provariadic"] != 0
        missing = None
        ncalls = 0
        for label, types in insts:
            shapes = []  # (list of arg type names, prefix for the last arg)
            if variadic:
                vt = cat.name(p["provariadic"])
                fixed = types[:-1]
                if vt == "any":
                    shapes += [(fixed, None), (fixed + ["any"], None), (fixed + ["any", "any"], None),
                               (fixed + ["any"] * 3, None), (fixed + ["_text"], "VARIADIC "),
                               (fixed + ["_int4"], "VARIADIC ")]
                else:
                    if vt in FAM1 or vt in FAM2:
                        # VARIADIC anyarray and the like: the last concrete
                        # type is the array, its element is what is spread.
                        el = cat.types[cat.by_name[types[-1]]["typelem"]]["typname"]
                    else:
                        el = vt
                    shapes += [(fixed + [el], None), (fixed + [el, el], None), (types, "VARIADIC ")]
            else:
                shapes.append((types, None))
                for k in range(1, p["pronargdefaults"] + 1):
                    shapes.append((types[:-k], None))
            for shape, last_prefix in shapes:
                args = []
                for i, tn in enumerate(shape):
                    ov = ARGUMENT_OVERRIDES.get((p["proname"], i))
                    if ov:
                        args.append(Arg(ov, ov, ov[0]))
                        continue
                    a = arg_for_type(cat, tn)
                    if a is None:
                        missing = tn
                        break
                    args.append(a)
                else:
                    for a in args:
                        for n in a.needs:
                            unit.need(n)
                    for call in calls_for(args):
                        if last_prefix:
                            call = call[:-1] + [last_prefix + call[-1]]
                        argtext = ", ".join(call)
                        sql = "SELECT pg_catalog.%s(%s)" % (p["qname"], argtext)
                        if p["proretset"]:
                            sql += " LIMIT 100"
                        unit.add(sql + ";")
                        ncalls += 1
        if ncalls == 0:
            stats.skipped["function: no values for argument type %s" % missing] += 1
            continue
        stats.counts["functions"] += 1
        units.append(unit)
    first = {}
    for u in units:
        first.setdefault(u.key[0], u)
    for name, calls in HAND_CALLS.items():
        if name not in first:
            sys.exit("hand-written calls for %s, which is not generated" % name)
        u = first[name]
        qname = next(p["qname"] for p in cat.procs if p["proname"] == name)
        for c in calls:
            u.add(c if c.startswith("SELECT ") else "SELECT pg_catalog.%s(%s);" % (qname, c))
        stats.counts["hand-written calls"] += len(calls)
    return units


def gen_operators(cat, stats):
    units = []
    for o in cat.operators:
        left = cat.name(o["oprleft"]) if o["oprleft"] else None
        right = cat.name(o["oprright"])
        argnames = [x for x in (left, right) if x]
        bad = [a for a in argnames if a in PSEUDO_SKIP]
        if bad:
            stats.skipped["operator: pseudo-type operand (%s)" % bad[0]] += 1
            continue
        insts = instantiate(cat, argnames)
        first = cat.by_name.get(argnames[0])
        group = CATEGORY_WORDS[first["typcategory"]] if first else "polymorphic"
        unit = Unit(group, (argnames[0], o["oprname"], tuple(argnames), o["oid"]),
                    "%s(%s)" % (o["oprname"], ", ".join(argnames)))
        op = "OPERATOR(pg_catalog.%s)" % o["oprname"]
        missing = None
        for label, types in insts:
            args = []
            for tn in types:
                a = arg_for_type(cat, tn)
                if a is None:
                    missing = tn
                    break
                args.append(a)
            else:
                for a in args:
                    for n in a.needs:
                        unit.need(n)
                for call in calls_for(args):
                    if left:
                        unit.add("SELECT %s %s %s;" % (call[0], op, call[1]))
                    else:
                        unit.add("SELECT %s %s;" % (op, call[0]))
        if not unit.statements:
            stats.skipped["operator: no values for operand type %s" % missing] += 1
            continue
        stats.counts["operators"] += 1
        units.append(unit)
    return units


def gen_casts(cat, stats):
    units = []
    for c in cat.casts:
        src = cat.types.get(c["castsource"])
        dst = cat.types.get(c["casttarget"])
        if src is None or dst is None:
            stats.skipped["cast: type outside pg_catalog"] += 1
            continue
        a = arg_for_type(cat, src["typname"])
        if a is None:
            stats.skipped["cast: no values for source type %s" % src["typname"]] += 1
            continue
        group = CATEGORY_WORDS[src["typcategory"]]
        unit = Unit(group, (src["typname"], dst["typname"]), "%s -> %s" % (src["typname"], dst["typname"]))
        targets = [(dst["qname"], dst["typname"])]
        for tm in TYPMODS.get(dst["typname"], []):
            targets.append(("%s(%s)" % (dst["qname"], tm), "%s_%s" % (dst["typname"], tm.replace(",", "_"))))
        for target, tag in targets:
            for v in a.full:
                unit.add("SELECT CAST(%s AS %s);" % (v, target))
            if c["castcontext"] in ("a", "i"):
                table = "gen_cast_" + tag
                unit.need("CREATE TEMP TABLE %s (c %s);" % (table, target))
                for v in a.full:
                    unit.add("INSERT INTO %s VALUES (%s) RETURNING c;" % (table, v))
        stats.counts["casts"] += 1
        units.append(unit)
    return units


def gen_typeio(cat, stats):
    units = []
    for typname in sorted(VALUES):
        t = cat.by_name.get(typname)
        if t is None:
            continue
        v = VALUES[typname]
        q = t["qname"]
        group = CATEGORY_WORDS.get(t["typcategory"], "misc")
        unit = Unit(group, (typname,), typname)
        if typname == ENUM_TYPE:
            unit.need(ENUM_SQL)
        extra = list(v["extra"])
        if t["typcategory"] == "A" and typname not in ("int2vector", "oidvector", "_cstring"):
            extra += ARRAY_BAD
        # Truncated and padded forms of the valid inputs.
        for s in v["full"]:
            if len(s) >= 4:
                extra.append(s[:len(s) // 2])
            extra.append(s + " x")
        seen = set(v["full"])
        bad = []
        for s in extra:
            if s not in seen:
                seen.add(s)
                bad.append(s)
        long_input = (v["full"][1] if len(v["full"]) > 1 else "x") * 1 + " " * 2000 + "y"
        if long_input not in seen:
            bad.append(long_input)
        send = t["typsend"] if t["typsend"] not in ("-", None) else None
        tmods = TYPMODS.get(typname, [])
        for s in v["full"]:
            x = "%s::%s" % (lit(s), q)
            unit.add("SELECT %s;" % x)
            unit.add("SELECT %s;" % x, ("binary",))
            if t["has_eq"]:
                unit.add("SELECT %s::text::%s = %s;" % (x, q, x))
            else:
                unit.add("SELECT %s::text::%s::text = %s::text;" % (x, q, x))
            if send:
                unit.add("SELECT pg_catalog.%s(%s);" % (send, x))
            for tm in tmods:
                unit.add("SELECT %s::%s(%s);" % (lit(s), q, tm))
        for s in bad:
            unit.add("SELECT %s::%s;" % (lit(s), q))
        for s in v["full"] + bad:
            unit.add("SELECT * FROM pg_catalog.pg_input_error_info(%s, %s);"
                     % (lit(s), lit(typname if typname == ENUM_TYPE else "pg_catalog." + q)))
        unit.add("SELECT NULL::%s;" % q, ("binary",))
        stats.counts["types"] += 1
        units.append(unit)
    return units


# Window frames every aggregate is run under.  `g` is id / 3, so it has
# peers; the ordering inside a peer group is that of the sort.
FRAMES = [
    "",
    "ORDER BY id",
    "ORDER BY id ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW",
    "ORDER BY id ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING",
    "ORDER BY id ROWS BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING",
    "ORDER BY id ROWS BETWEEN 2 FOLLOWING AND 3 FOLLOWING",
    "ORDER BY id ROWS BETWEEN 2 PRECEDING AND 1 PRECEDING",
    "ORDER BY id RANGE BETWEEN 1 PRECEDING AND 1 FOLLOWING",
    "ORDER BY id RANGE BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING",
    "ORDER BY g GROUPS BETWEEN 1 PRECEDING AND CURRENT ROW",
    "ORDER BY g RANGE BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING",
    "ORDER BY id ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING EXCLUDE CURRENT ROW",
    "ORDER BY g ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING EXCLUDE GROUP",
    "ORDER BY g GROUPS BETWEEN 1 PRECEDING AND 1 FOLLOWING EXCLUDE TIES",
    "ORDER BY g RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW EXCLUDE NO OTHERS",
    "PARTITION BY g ORDER BY id",
    "ORDER BY id DESC ROWS BETWEEN UNBOUNDED PRECEDING AND 1 FOLLOWING",
]


def agg_rows(cat, types):
    """A VALUES list (id, g, a1, a2, ...) over the given argument types: every
    value of each, NULLs and duplicates; or None."""
    cols = []
    for tn in types:
        if tn == "any":
            tn = "int4"
        if tn == "record":
            # Rows of one shape: VALUES needs them to match.
            cols.append(AGG_RECORDS)
            continue
        a = arg_for_type(cat, tn)
        if a is None:
            return None
        vals = a.full[1:]
        if not vals:
            return None
        cols.append(vals[:1] + [a.full[0]] + vals[1:] + vals[:2] + [a.full[0]])
    n = max((len(c) for c in cols), default=8)
    if not cols:
        cols = []
    rows = []
    for i in range(n):
        cells = ["%d" % (i + 1), "%d" % ((i + 1) // 3)] + [c[i % len(c)] for c in cols]
        rows.append("(" + ", ".join(cells) + ")")
    names = ["id", "g"] + ["a%d" % (i + 1) for i in range(len(types))]
    return "(VALUES %s) AS v(%s)" % (", ".join(rows), ", ".join(names))


FRACTION = ["NULL::float8", "'0'::float8", "'0.25'::float8", "'0.5'::float8", "'1'::float8", "'1.5'::float8",
            "'-0.1'::float8", "'NaN'::float8"]
FRACTIONS = ["NULL::_float8", "'{0,0.5,1}'::_float8", "'{}'::_float8", "'{NULL,0.3}'::_float8",
             "'{{0.1,0.2},{0.3,0.4}}'::_float8", "'{2}'::_float8"]


def gen_aggregates(cat, stats):
    units = []
    procs = {p["oid"]: p for p in cat.procs}
    for ag in cat.aggs:
        p = procs[ag["oid"]]
        argnames = [cat.name(a) for a in p["args"]]
        insts = instantiate(cat, argnames)
        first = cat.by_name.get(argnames[0]) if argnames else None
        group = "noargs" if not argnames else CATEGORY_WORDS[first["typcategory"]] if first else "polymorphic"
        unit = Unit(group, (p["proname"], p["oid"]), "%s(%s)" % (p["proname"], ", ".join(argnames)))
        fn = "pg_catalog." + p["qname"]
        nd = ag["aggnumdirectargs"]
        for label, types in insts:
            if ENUM_TYPE in types:
                unit.need(ENUM_SQL)
            if ag["aggkind"] == "h":
                # rank(VARIADIC "any") WITHIN GROUP (ORDER BY VARIADIC "any").
                for tn in ("int4", "text", "float8", "timestamptz"):
                    src = agg_rows(cat, [tn])
                    a = arg_for_type(cat, tn)
                    for v in a.reduced:
                        unit.add("SELECT %s(%s) WITHIN GROUP (ORDER BY a1) FROM %s;" % (fn, v, src))
                    unit.add("SELECT %s(%s) WITHIN GROUP (ORDER BY a1 DESC NULLS LAST) FROM %s;"
                             % (fn, a.base, src))
                src = agg_rows(cat, ["int4", "text"])
                unit.add("SELECT %s('2'::int4, 'abc'::text) WITHIN GROUP (ORDER BY a1, a2) FROM %s;" % (fn, src))
                unit.add("SELECT g, %s('2'::int4) WITHIN GROUP (ORDER BY a1) FROM %s GROUP BY g ORDER BY g;"
                         % (fn, agg_rows(cat, ["int4"])))
                unit.add("SELECT %s('2'::int4) WITHIN GROUP (ORDER BY a1) FROM %s WHERE false;"
                         % (fn, agg_rows(cat, ["int4"])))
                continue
            direct, aggregated = types[:nd], types[nd:]
            src = agg_rows(cat, aggregated)
            if src is None:
                continue
            cols = ", ".join("a%d" % (i + 1) for i in range(len(aggregated)))
            if ag["aggkind"] == "o":
                if direct:
                    dvals = FRACTION if direct[0] == "float8" else FRACTIONS
                else:
                    dvals = [""]
                for d in dvals:
                    unit.add("SELECT %s(%s) WITHIN GROUP (ORDER BY %s) FROM %s;" % (fn, d, cols, src))
                    unit.add("SELECT g, %s(%s) WITHIN GROUP (ORDER BY %s DESC) FROM %s GROUP BY g ORDER BY g;"
                             % (fn, d, cols, src))
                d = dvals[min(3, len(dvals) - 1)]
                unit.add("SELECT %s(%s) WITHIN GROUP (ORDER BY %s) FILTER (WHERE id %% 2 = 0) FROM %s;"
                         % (fn, d, cols, src))
                unit.add("SELECT %s(%s) WITHIN GROUP (ORDER BY %s) FROM %s WHERE false;" % (fn, d, cols, src))
                unit.add("SELECT %s(%s) WITHIN GROUP (ORDER BY %s) OVER () FROM %s;" % (fn, d, cols, src))
                continue
            call = cols if cols else "*"
            unit.add("SELECT %s(%s) FROM %s;" % (fn, call, src))
            unit.add("SELECT %s(%s) FROM %s WHERE false;" % (fn, call, src))
            if cols:
                unit.add("SELECT %s(%s) FROM %s WHERE a1 IS NULL;" % (fn, call, src))
                unit.add("SELECT %s(DISTINCT %s) FROM %s;" % (fn, cols, src))
                unit.add("SELECT %s(%s ORDER BY %s DESC, id) FROM %s;" % (fn, cols, cols.split(",")[0], src))
            unit.add("SELECT %s(%s) FILTER (WHERE id %% 2 = 0) FROM %s;" % (fn, call, src))
            unit.add("SELECT g, %s(%s) FROM %s GROUP BY g ORDER BY g;" % (fn, call, src))
            unit.add("SELECT %s(%s) FROM %s GROUP BY ROLLUP (g) ORDER BY g;" % (fn, call, src))
            frames = list(FRAMES)
            if len(aggregated) == 1 and aggregated[0] in RANGE_OFFSETS:
                off = RANGE_OFFSETS[aggregated[0]]
                frames.append("ORDER BY a1, id RANGE BETWEEN %s PRECEDING AND %s FOLLOWING" % (off, off))
                frames.append("ORDER BY a1 DESC RANGE BETWEEN CURRENT ROW AND %s FOLLOWING EXCLUDE TIES" % off)
            for fr in frames:
                unit.add("SELECT id, %s(%s) OVER (%s) FROM %s ORDER BY id;" % (fn, call, fr, src))
        if not unit.statements:
            stats.skipped["aggregate: no values for its argument types"] += 1
            continue
        stats.counts["aggregates"] += 1
        units.append(unit)
    for p in cat.procs:
        if p["prokind"] != "w":
            continue
        argnames = [cat.name(a) for a in p["args"]]
        unit = Unit("window", (p["proname"], p["oid"]), "%s(%s)" % (p["proname"], ", ".join(argnames)))
        fn = "pg_catalog." + p["qname"]
        # Frames matter to first_value, last_value and nth_value only; the
        # others get a few.
        frames = FRAMES if p["proname"] in ("first_value", "last_value", "nth_value") else \
            [FRAMES[1], FRAMES[15], FRAMES[16], "ORDER BY g"]
        for label, types in instantiate(cat, argnames):
            poly = [t for t, d in zip(types, argnames) if d in FAM1 or d in FAM2]
            elem = poly[0] if poly else "int4"
            src = agg_rows(cat, [elem])
            if src is None:
                continue
            ints = ["NULL::int4", "'0'::int4", "'1'::int4", "'2'::int4", "'-1'::int4", "'100'::int4"]
            parts = []
            for i, (tn, d) in enumerate(zip(types, argnames)):
                if (d in FAM1 or d in FAM2) and i == 0:
                    parts.append(["a1"])
                elif d in FAM1 or d in FAM2:
                    a = arg_for_type(cat, tn)
                    parts.append([a.base, a.full[0]])
                else:
                    parts.append(ints)
            combos = [[]]
            for opts in parts:
                combos = [c + [o] for c in combos for o in opts]
            for k, c in enumerate(combos):
                for fr in (frames if k == 0 else frames[:2]):
                    unit.add("SELECT id, %s(%s) OVER (%s) FROM %s ORDER BY id;" % (fn, ", ".join(c), fr, src))
        stats.counts["window functions"] += 1
        units.append(unit)
    return units


# ---------------------------------------------------------------------------
# Files.
# ---------------------------------------------------------------------------


def pack(kind, units, what):
    """Split units into files: {relative path: text}."""
    files = {}
    by_group = collections.OrderedDict()
    for u in sorted(units, key=lambda u: (u.group, u.key)):
        by_group.setdefault(u.group, []).append(u)
    for group, us in by_group.items():
        chunks = []
        cur = []
        size = 0
        for u in us:
            pieces = [u.statements[i:i + FILE_LIMIT] for i in range(0, len(u.statements), FILE_LIMIT)]
            for piece in pieces:
                if cur and size + len(piece) > FILE_LIMIT:
                    chunks.append(cur)
                    cur, size = [], 0
                cur.append((u, piece))
                size += len(piece)
        if cur:
            chunks.append(cur)
        for i, chunk in enumerate(chunks):
            path = "%s/%s_%02d.sql" % (kind, group, i + 1)
            titles = []
            for u, _ in chunk:
                if u.title not in titles:
                    titles.append(u.title)
            lines = ["-- GENERATED FILE: do not edit by hand.",
                     "-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with",
                     "--     " + COMMAND,
                     "-- %s, %s (%d of %d): %d statements." % (what, group, i + 1, len(chunks),
                                                                sum(len(p) for _, p in chunk)),
                     "-- From %s to %s." % (titles[0], titles[-1]),
                     "--@ errors unchecked",
                     ""]
            needs = []
            for u, _ in chunk:
                for n in u.needs:
                    if n not in needs:
                        needs.append(n)
            lines += needs
            if needs:
                lines.append("")
            last = None
            for u, piece in chunk:
                if u is not last:
                    lines.append("-- " + u.title)
                    last = u
                for directives, sql in piece:
                    for d in directives:
                        lines.append("--@ " + d)
                    lines.append(sql)
            files[path] = "\n".join(lines) + "\n"
    return files


def generate(cat):
    stats = Stats()
    files = {}
    files.update(pack("functions", gen_functions(cat, stats), "Functions by the category of the first argument"))
    files.update(pack("operators", gen_operators(cat, stats), "Operators by the category of the left operand"))
    files.update(pack("casts", gen_casts(cat, stats), "Casts by the category of the source type"))
    files.update(pack("typeio", gen_typeio(cat, stats), "Type input and output by category"))
    files.update(pack("aggregates", gen_aggregates(cat, stats),
                      "Aggregates and window functions by the category of the first argument"))
    return files, stats


def write(files):
    if os.path.isdir(OUT):
        shutil.rmtree(OUT)
    for path in sorted(files):
        full = os.path.join(OUT, path)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, "w", encoding="utf-8", newline="\n") as f:
            f.write(files[path])


# ---------------------------------------------------------------------------
# Probe: run every statement once in the throwaway oracle.
# ---------------------------------------------------------------------------

PROBE_FN = """CREATE FUNCTION pg_temp.gen_probe(q text) RETURNS text LANGUAGE plpgsql AS $f$
DECLARE t0 timestamptz := clock_timestamp(); st text := '00000'; msg text := '';
BEGIN
  BEGIN EXECUTE q; EXCEPTION WHEN OTHERS THEN st := SQLSTATE; msg := SQLERRM; END;
  RETURN st || ' ' || round(extract(epoch FROM clock_timestamp() - t0) * 1000)::int || ' '
    || CASE WHEN st = 'XX000' THEN replace(replace(msg, E'\\t', ' '), E'\\n', ' ') ELSE '' END;
END $f$;"""


def statements_of(text):
    """(line number, sql) of the statements of a generated file (one per line)."""
    out = []
    for i, line in enumerate(text.split("\n")):
        if line and not line.startswith("--"):
            out.append((i + 1, line))
    return out


def probe(oracle, files, report):
    states = collections.Counter()
    found = {}
    slow = []
    worst = []
    for path in sorted(files):
        stmts = statements_of(files[path])
        lines_of = dict(stmts)
        setup = [s for _, s in stmts if s.startswith("CREATE ")]
        todo = [(ln, s) for ln, s in stmts if not s.startswith("CREATE ")]
        start = 0
        while start < len(todo):
            script = ["SET client_min_messages = error;", "SET statement_timeout = '20s';", PROBE_FN] + setup
            for ln, s in todo[start:]:
                script.append("SELECT %d, pg_temp.gen_probe(%s);" % (ln, lit(s.rstrip(";"))))
            r = subprocess.run(oracle.psql_args(), input="\n".join(script).encode("utf-8"),
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            done = 0
            for line in r.stdout.decode("utf-8", "replace").split("\n"):
                parts = line.split("\t")
                if len(parts) != 2 or " " not in parts[1]:
                    continue
                ln = int(parts[0])
                st, ms, msg = parts[1].split(" ", 2)
                states[st] += 1
                ms = int(ms)
                sql = lines_of[ln]
                if st == "XX000":
                    worst.append((path, ln, "internal error: " + msg))
                    found[sql] = "internal error: " + msg
                if st == "57014" or ms > SLOW_MS // 2:
                    slow.append((ms, path, ln))
                if st == "57014" or ms > SLOW_MS:
                    found[sql] = "slow: over %d ms" % SLOW_MS
                done += 1
            start += done
            if start < len(todo):
                ln, s = todo[start]
                worst.append((path, ln, "connection lost: " + r.stderr.decode("utf-8", "replace").strip()[-300:]))
                found[s] = "crash: the oracle lost the connection"
                start += 1
                # The postmaster restarts after a crash; wait for it.
                for _ in range(60):
                    if subprocess.run([oracle.bin("pg_isready"), "-h", oracle.dir, "-p", "5432"],
                                      stdout=subprocess.DEVNULL).returncode == 0:
                        break
                    time.sleep(1)
        print("probed %s: %d statements" % (path, len(todo)), file=sys.stderr)
    with open(report, "w") as f:
        f.write("SQLSTATE counts:\n")
        for st, n in states.most_common():
            f.write("  %s %d\n" % (st, n))
        f.write("\nSlow (ms, file, line):\n")
        for ms, path, ln in sorted(slow, reverse=True):
            f.write("  %d %s:%d\n" % (ms, path, ln))
        f.write("\nInternal errors and crashes:\n")
        for path, ln, what in worst:
            f.write("  %s:%d %s\n" % (path, ln, what))
    print("probe report in %s" % report, file=sys.stderr)
    return found


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--oracle", required=True, help="install prefix of the oracle (has bin/initdb)")
    ap.add_argument("--probe", metavar="REPORT", help="also run every statement once and write a report here")
    ap.add_argument("--record-exclusions", action="store_true",
                    help="with --probe: add what the probe found to catalog-excluded.tsv, then generate again")
    ap.add_argument("--stats", action="store_true", help="print what was covered and left out")
    opts = ap.parse_args()
    load_exclusions()
    with Oracle(os.path.abspath(opts.oracle)) as oracle:
        cat = Catalog(oracle)
        files, stats = generate(cat)
        write(files)
        total = sum(len(statements_of(t)) for t in files.values())
        print("%d files, %d statements" % (len(files), total), file=sys.stderr)
        if opts.stats:
            for k, n in sorted(stats.counts.items()):
                print("covered %-20s %d" % (k, n))
            for k, n in sorted(stats.excluded.items()):
                print("excluded %-40s %d" % (k, n))
            for k, n in sorted(EXCLUDED_COUNTS.items()):
                print("excluded statements: %-40s %d" % (k, n))
            for k, n in sorted(stats.skipped.items()):
                print("skipped %-60s %d" % (k, n))
            for path in sorted(files):
                print("%6d %s" % (len(statements_of(files[path])), path))
        if opts.probe:
            found = probe(oracle, files, os.path.abspath(opts.probe))
            if opts.record_exclusions and found:
                save_exclusions(found)
                print("recorded %d exclusions; run again without --probe to regenerate" % len(found),
                      file=sys.stderr)


if __name__ == "__main__":
    main()

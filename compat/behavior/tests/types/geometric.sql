-- The geometric types: point, line, lseg, box, path, polygon and circle.
-- Every input syntax, every operator and function on stored values,
-- degenerate shapes, infinities and NaN, the fuzzy comparisons, the indexes
-- that support them, and a small spatial story on a grid of shapes.
-- Floating-point output is compared to the last digit: both builds avoid
-- fused multiply-add, so the same arithmetic gives the same bits.

-- Input syntax variants and the canonical output.
SELECT v, v::point FROM (VALUES ('(1,2)'), ('1,2'), (' ( 1.5 , -2.25 ) '), ('1e3,-2.5E-3'), ('(0.1,0.2)'),
                                ('(-0,0)'), ('(NaN,1)'), ('(Infinity,-Infinity)'), ('(1e300,-1e-300)'),
                                ('(123456789012345678,0.000001)')) t(v) ORDER BY 1;

SELECT v, v::line FROM (VALUES ('{1,-1,0}'), ('{0,1,-3}'), ('{2,0,-4}'), ('[(0,0),(1,1)]'), ('(0,0),(2,1)'),
                               ('((1,5),(1,-5))'), ('[(-1,2),(3,2)]'), (' { 1.5 , 2 , 3 } ')) t(v) ORDER BY 1;

SELECT v, v::lseg FROM (VALUES ('[(0,0),(1,1)]'), ('((0,0),(1,1))'), ('(0,0),(1,1)'), ('0,0,1,1'), ('[(2,2),(2,2)]'),
                               ('[(-1.5,1e10),(3,-0)]')) t(v) ORDER BY 1;

SELECT v, v::box FROM (VALUES ('(1,1),(0,0)'), ('((0,0),(1,1))'), ('0,0,1,1'), ('(0,1),(1,0)'), ('(2,2),(2,2)'),
                              ('((-1,-1),(-3,4))'), ('(1e-5,0),(0,1e5)')) t(v) ORDER BY 1;

SELECT v, v::path, isopen(v::path), npoints(v::path)
FROM (VALUES ('[(0,0),(1,1),(2,0)]'), ('((0,0),(1,1),(2,0))'), ('(0,0),(1,1),(2,0)'), ('0,0,1,1,2,0'),
             ('[(5,5)]'), ('((5,5))'), ('[(0,0),(0,0),(1,0)]'), ('[ ( 1 , 2 ) , ( 3 , 4 ) ]')) t(v) ORDER BY 1;

SELECT v, v::polygon, npoints(v::polygon)
FROM (VALUES ('((0,0),(1,1),(2,0))'), ('(0,0),(1,1),(2,0)'), ('0,0,1,1,2,0'), ('((0,0))'), ('((1,1),(1,1),(1,1))'),
             ('((0,0),(4,0),(4,4),(2,1),(0,4))')) t(v) ORDER BY 1;

SELECT v, v::circle FROM (VALUES ('<(0,0),1>'), ('((0,0),1)'), ('(0,0),1'), ('0,0,1'), ('<(1.5,-2),0>'),
                                 ('< ( 1 , 2 ) , 3 >'), ('<(0,0),Infinity>'), ('<(NaN,0),1>')) t(v) ORDER BY 1;

-- Malformed input to every input function.
--@ error 22P02
SELECT '(1,2'::point;

--@ error 22P02
SELECT '1,2,3'::point;

--@ error 22P02
SELECT 'one,two'::point;

--@ error 22003
SELECT '(1e400,0)'::point;

--@ error 22P02
SELECT ''::point;

--@ error 22P02
SELECT '{1,2}'::line;

--@ error 22P02
SELECT '{0,0,1}'::line;

--@ error 22P02
SELECT '[(1,1),(1,1)]'::line;

--@ error 22P02
SELECT '{1,2,3'::line;

--@ error 22P02
SELECT '[(0,0),(1,1)'::lseg;

--@ error 22P02
SELECT '[(0,0)]'::lseg;

--@ error 22P02
SELECT '(1,1),(2)'::box;

--@ error 22P02
SELECT '((0,0),(1,1)),x'::box;

--@ error 22P02
SELECT '[(0,0),(1,1)'::path;

--@ error 22P02
SELECT '[]'::path;

--@ error 22P02
SELECT '((0,0),(1,1)]'::path;

--@ error 22P02
SELECT '()'::polygon;

--@ error 22P02
SELECT '((0,0),(1,1)'::polygon;

--@ error 22P02
SELECT '[(0,0),(1,1),(2,0)]'::polygon;

--@ error 22P02
SELECT '<(0,0),-1>'::circle;

--@ error 22P02
SELECT '<(0,0),1'::circle;

--@ error 22P02
SELECT '<(0,0),1>x'::circle;

--@ error 22P02
SELECT '<(0,0)>'::circle;

-- Constructors check less than the input functions do.  "Zero" is anything
-- within the fuzzy epsilon of 1e-6.
SELECT circle(point(0, 0), -2), polygon(2, circle '<(0,0),1>'), polygon(3, circle '<(3,3),2e-6>'),
       box(point '(1,1)'), lseg(point '(1,1)', point '(1,1)');

--@ error 0A000
SELECT polygon(4, circle '<(0,0),0>');

--@ error 0A000
SELECT polygon(4, circle '<(0,0),9e-7>');

--@ error 22023
SELECT polygon(0, circle '<(0,0),1>');

--@ error 22023
SELECT line(point '(1,1)', point '(1,1)');

-- Output precision follows extra_float_digits.
SELECT point(0.1, 1.0 / 3), circle(point(2.0 / 3, 0.1), 1e-7), box(point(1e15 + 0.3, 0), point(0, 1e-15)),
       lseg(point(pi(), exp(1)), point(sqrt(2), 1e22));
SET extra_float_digits = 3;
SELECT point(0.1, 1.0 / 3), circle(point(2.0 / 3, 0.1), 1e-7), box(point(1e15 + 0.3, 0), point(0, 1e-15)),
       lseg(point(pi(), exp(1)), point(sqrt(2), 1e22)), line(point(0, 0.1), point(3, 1));
SET extra_float_digits = 0;
SELECT point(0.1, 1.0 / 3), circle(point(2.0 / 3, 0.1), 1e-7), line(point(0, 0.1), point(3, 1));
SET extra_float_digits = -10;
SELECT point(0.1, 1.0 / 3), circle(point(2.0 / 3, 0.1), 1e-7), line(point(0, 0.1), point(3, 1));
RESET extra_float_digits;

-- A table of computed shapes: three hundred rows on a grid, then the odd ones.
CREATE TABLE geo (
    id int PRIMARY KEY,
    p  point,
    l  line,
    s  lseg,
    b  box,
    op path,
    cp path,
    pg polygon,
    c  circle
);

INSERT INTO geo
SELECT g,
       point(g % 20 * 1.5 - 7, g / 20 * 2.25 - 5),
       CASE WHEN g % 4 = 2 THEN line(point(g % 7, g % 5), point(g % 7 + 1 + g % 3, g % 5))
            WHEN g % 3 = 0 THEN line(point(g % 7, g % 5), point(g % 7, g % 5 + g % 4 - 2))
            ELSE line(point(g % 7, g % 5), point(g % 7 + g % 3, g % 5 + g % 4 - 2)) END,
       lseg(point(g % 11, g % 13), point(g % 11 + g % 4 - 1.5, g % 13 + (g % 6) * 0.5)),
       box(point(g % 17 - 4, g % 19 - 6), point(g % 17 - 4 + 0.5 * (1 + g % 5), g % 19 - 6 + 0.25 * (g % 4))),
       ('[' || (SELECT string_agg('(' || (g % 9 + k * k * 0.5) || ',' || (g % 8 - k * (k % 3) * 0.75) || ')', ',' ORDER BY k)
                FROM generate_series(0, 1 + g % 4) k) || ']')::path,
       ('(' || (SELECT string_agg('(' || (g % 9 + k * 1.25) || ',' || (g % 8 + (k % 2) * (1 + g % 3)) || ')', ',' ORDER BY k)
                FROM generate_series(0, 2 + g % 3) k) || ')')::path,
       CASE g % 3
           WHEN 0 THEN polygon(3 + g % 5, circle(point(g % 10 - 5, g % 12 - 6), 0.5 + g % 4))
           WHEN 1 THEN polygon(box(point(g % 13 - 6, g % 7 - 3), point(g % 13 - 4, g % 7 - 1 + g % 2)))
           ELSE ('((' || g % 10 || ',' || g % 6 || '),(' || g % 10 + 4 || ',' || g % 6 || '),('
                 || g % 10 + 4 || ',' || g % 6 + 4 || '),(' || g % 10 + 2 || ',' || g % 6 + 1 || '),('
                 || g % 10 || ',' || g % 6 + 4 || '))')::polygon
       END,
       circle(point(g % 15 - 7.5, g % 9 - 4), (g % 7) * 0.75)
FROM generate_series(1, 300) g;

-- Boundary rows: nulls, degenerate shapes, infinities, NaN, huge and tiny values.
INSERT INTO geo (id) VALUES (1001);

INSERT INTO geo VALUES
(1002, '(0,0)', '{0,1,0}', '[(1,1),(1,1)]', '(2,2),(2,2)', '[(3,3)]', '((3,3))', '((4,4))', '<(5,5),0>'),
(1003, '(-0,-0)', '{1,0,-2}', '[(0,0),(0,5)]', '(0,1),(5,1)', '[(0,0),(0,0),(0,0)]', '((0,0),(1,0),(0,0))',
       '((0,0),(2,0),(2,2),(2,2),(0,2))', '<(0,0),1e-150>'),
(1004, '(1e150,-1e150)', '{1e150,1,0}', '[(1e150,1e150),(-1e150,-1e150)]', '(1e150,1e150),(-1e150,-1e150)',
       '[(1e150,0),(-1e150,0)]', '((1e150,0),(0,1e150),(-1e150,0))', '((1e-150,0),(0,1e-150),(-1e-150,0))',
       '<(1e150,1e150),1e150>'),
(1005, '(Infinity,-Infinity)', '{1,1,-Infinity}', '[(0,0),(Infinity,1)]', '(Infinity,Infinity),(-Infinity,-Infinity)',
       '[(0,0),(Infinity,0)]', '((0,0),(1,Infinity),(2,0))', '((0,0),(Infinity,0),(0,1))', '<(0,0),Infinity>'),
(1006, '(NaN,1)', '{NaN,1,0}', '[(NaN,0),(1,1)]', '(NaN,1),(0,0)', '[(NaN,NaN),(1,1)]', '((0,0),(NaN,1),(1,0))',
       '((0,0),(1,NaN),(1,0))', '<(NaN,NaN),NaN>'),
(1007, '(0.1,0.2)', '{0.1,0.2,0.3}', '[(0.1,0.2),(0.3,0.4)]', '(0.3,0.4),(0.1,0.2)', '[(0.1,0.2),(0.3,0.4)]',
       '((0.1,0.2),(0.3,0.4),(0.5,0.1))', '((0.1,0.2),(0.3,0.4),(0.5,0.1))', '<(0.1,0.2),0.3>'),
(1008, '(1.00000000001,1)', '{1,1.00000000001,-1}', '[(0,0),(1e-11,1)]', '(1,1),(0,1e-11)', '[(0,0),(1,1e-11),(2,0)]',
       '((0,0),(1,0),(1,1),(0,1))', '((0,0),(3,0),(3,3),(1.5,0.5),(0,3))', '<(1,1),1.00000000001>');

-- Text, binary, and a few subscripts.
SELECT * FROM geo WHERE id <= 6 OR id % 50 = 0 OR id > 1000 ORDER BY id;

--@ binary
SELECT * FROM geo WHERE id <= 6 OR id % 75 = 0 OR id > 1000 ORDER BY id;

SELECT id, p[0], p[1], s[0], s[1], b[0], b[1], (b[0])[1], s[1][0], p[2], b[-1] FROM geo WHERE id <= 4 OR id > 1001 ORDER BY id;

-- Parameters in, text and binary.
--@ bind (2.5,-1) '<(0,0),3>' '((0,0),(4,0),(4,4))' '[(0,0),(1,1)]' '(1,1),(-1,-1)'
SELECT $1::point <@ $2::circle, $1::point <@ $3::polygon, $1::point <-> $4::lseg, $5::box @> $1::point, $1::point, $2::circle;

--@ binary
--@ bind '{1,-1,0}' '[(0,0),(1,1),(2,0)]' '((0,0),(1,1),(2,0))' '0,0,1'
SELECT $1::line, $2::path, $3::path, $4::circle, $3::path::polygon;

--@ error 22P02
--@ bind '<(0,0),-5>'
SELECT $1::circle;

-- Functions of one shape.
SELECT id, area(b), center(b), diagonal(b), height(b), width(b), box(c), point(b), polygon(b), lseg(b), circle(b)
FROM geo WHERE id <= 5 OR id % 37 = 0 OR id > 1001 ORDER BY id;

SELECT id, area(c), center(c), diameter(c), radius(c), point(c), box(c), CASE WHEN radius(c) > 1e-6 THEN polygon(c) END,
       CASE WHEN radius(c) > 1e-6 THEN polygon(6, c) END, @@ c
FROM geo WHERE id <= 5 OR id % 41 = 0 OR id > 1001 ORDER BY id;

SELECT id, length(op), length(cp), @-@ op, @-@ cp, area(cp), area(op), isopen(op), isclosed(cp), npoints(op), # cp,
       pclose(op), popen(cp), polygon(cp)
FROM geo WHERE id <= 5 OR id % 43 = 0 OR id > 1001 ORDER BY id;

SELECT id, npoints(pg), # pg, @@ pg, point(pg), box(pg), circle(pg), path(pg), area(path(pg)), length(path(pg))
FROM geo WHERE id <= 6 OR id % 47 = 0 OR id > 1001 ORDER BY id;

SELECT id, s, length(s), @-@ s, @@ s, point(s), ?- s, ?| s, ishorizontal(s), isvertical(s), box(s[0], s[1])
FROM geo WHERE id <= 8 OR id % 53 = 0 OR id > 1001 ORDER BY id;

SELECT id, l, ?- l, ?| l, ishorizontal(l), isvertical(l), CASE WHEN l[1] <> 0 THEN l = line(point(0, -l[2] / l[1]), point(1, -(l[0] + l[2]) / l[1])) END
FROM geo WHERE (id <= 12 OR id > 1001) ORDER BY id;

--@ error 22023
SELECT polygon(op) FROM geo WHERE id = 1;


-- Translation, scaling and rotation.
SELECT id, p + '(1,-1)', p - '(0.5,0.5)', p * '(2,0)', p * '(0,1)', p * '(1,1)', p / '(2,0)', p / '(1,1)',
       b + '(1,1)', b * '(0,1)', b / '(2,2)', c * '(2,0)', c / '(0,2)', op + '(10,10)', cp * '(0,-1)', op / '(4,0)'
FROM geo WHERE id <= 4 OR id % 59 = 0 OR id > 1001 ORDER BY id;

SELECT op + cp, op + op, cp + op FROM geo WHERE id IN (1, 2, 1002) ORDER BY id;

--@ error 22012
SELECT p / '(0,0)' FROM geo WHERE id = 1;

--@ error 22012
SELECT b / '(0,0)' FROM geo WHERE id = 1;

--@ error 22003
SELECT point '(1e200,1e200)' * point '(1e200,1)';

-- Distances between every pair that has one.
SELECT id, p <-> '(0,0)', p <-> l, l <-> p, p <-> s, s <-> p, p <-> b, b <-> p, p <-> op, op <-> p, p <-> cp,
       p <-> pg, pg <-> p, p <-> c, c <-> p
FROM geo WHERE id <= 6 OR id % 31 = 0 OR id > 1001 ORDER BY id;

SELECT id, l <-> line '{1,-1,1}', l <-> s, s <-> l, s <-> lseg '[(0,0),(3,4)]', s <-> b, b <-> s, b <-> box '(1,1),(-1,-1)',
       op <-> cp, cp <-> path '[(0,0),(10,0)]', pg <-> c, c <-> pg, pg <-> polygon '((0,0),(1,0),(0,1))',
       c <-> circle '<(0,0),2>'
FROM geo WHERE id <= 6 OR id % 29 = 0 OR id > 1001 ORDER BY id;

-- Closest points and intersections.
SELECT id, p ## l, p ## s, p ## b, s ## b, s ## lseg '[(0,0),(0,10)]', l ## s, s # lseg '[(0,0),(10,10)]',
       l # line '{1,-1,0}', b # box '(2,2),(-2,-2)'
FROM geo WHERE id <= 8 OR id % 61 = 0 OR id > 1001 ORDER BY id;

SELECT id, s ?# lseg '[(0,0),(10,10)]', s ?# b, s ?# l, l ?# line '{0,1,-1}', l ?# b, b ?# box '(0,0),(1,1)',
       op ?# cp, op ?# path '[(-10,0),(10,0)]'
FROM geo WHERE id <= 10 OR id % 67 = 0 OR id > 1001 ORDER BY id;

SELECT lseg '[(0,0),(2,2)]' # lseg '[(0,2),(2,0)]', lseg '[(0,0),(1,1)]' # lseg '[(2,2),(3,3)]',
       lseg '[(0,0),(2,0)]' # lseg '[(1,0),(3,0)]', line '{1,-1,0}' # line '{1,-1,5}', line '{0,1,0}' # line '{1,0,0}',
       box '(1,1),(0,0)' # box '(3,3),(2,2)', box '(2,2),(0,0)' # box '(3,3),(2,2)',
       point '(5,5)' ## lseg '[(0,0),(2,0)]', point '(1,5)' ## line '{0,1,0}', point '(5,5)' ## box '(1,1),(0,0)',
       point '(0.5,0.5)' ## box '(1,1),(0,0)', lseg '[(-1,5),(1,5)]' ## box '(1,1),(0,0)';

--@ error 42883
SELECT l <-> b FROM geo WHERE id = 1;

--@ error 42883
SELECT p ## c FROM geo WHERE id = 1;

-- Containment, overlap and position.
SELECT id, b @> p, p <@ b, b @> box '(1,1),(0,0)', box '(1,1),(0,0)' <@ b, cp @> p, p <@ cp, pg @> p, p <@ pg,
       c @> p, p <@ c, c @> circle '<(0,0),0.5>', p <@ s, p <@ l, s <@ b, s <@ l, pg @> polygon '((0,0),(0.5,0),(0,0.5))'
FROM geo WHERE id <= 8 OR id % 23 = 0 OR id > 1001 ORDER BY id;

SELECT id, b && box '(2,2),(0,0)', pg && polygon '((0,0),(3,0),(0,3))', c && circle '<(0,0),2>',
       b << box '(10,10),(9,9)', b >> box '(-9,-9),(-10,-10)', b &< box '(1,1),(0,0)', b &> box '(1,1),(0,0)',
       b <<| box '(1,10),(0,9)', b |>> box '(1,-9),(0,-10)', b &<| box '(1,1),(0,0)', b |&> box '(1,1),(0,0)',
       b <^ box '(1,10),(0,0)', b >^ box '(1,0),(0,-10)'
FROM geo WHERE id <= 8 OR id % 27 = 0 OR id > 1001 ORDER BY id;

SELECT id, pg << polygon '((5,0),(6,0),(5,1))', pg >> polygon '((-5,0),(-6,0),(-5,1))', pg &< polygon '((0,0),(1,0),(0,1))',
       pg &> polygon '((0,0),(1,0),(0,1))', pg <<| polygon '((0,5),(1,5),(0,6))', pg |>> polygon '((0,-5),(1,-5),(0,-6))',
       pg &<| polygon '((0,0),(1,0),(0,1))', pg |&> polygon '((0,0),(1,0),(0,1))',
       c << circle '<(10,0),1>', c >> circle '<(-10,0),1>', c &< circle '<(0,0),1>', c &> circle '<(0,0),1>',
       c <<| circle '<(0,10),1>', c |>> circle '<(0,-10),1>', c &<| circle '<(0,0),1>', c |&> circle '<(0,0),1>'
FROM geo WHERE id <= 8 OR id % 33 = 0 OR id > 1001 ORDER BY id;

SELECT id, p << '(0,0)', p >> '(0,0)', p <<| '(0,0)', p |>> '(0,0)', p <^ '(0,0)', p >^ '(0,0)', p ?- '(5,0)',
       p ?| '(-7,5)', ishorizontal(p, '(5,-5)'), isvertical(p, '(-7,5)'), slope(p, '(0,0)'), p ~= '(-5.5,-5)', p <> '(-5.5,-5)'
FROM geo WHERE id <= 6 OR id % 39 = 0 OR id > 1001 ORDER BY id;

-- Parallel, perpendicular, horizontal, vertical.
SELECT a, b, a ?|| b, a ?-| b, isparallel(a, b), isperp(a, b), ?- a, ?| a, a = b
FROM (VALUES (lseg '[(0,0),(1,1)]', lseg '[(5,5),(7,7)]'), ('[(0,0),(1,1)]', '[(0,1),(1,0)]'), ('[(0,0),(0,3)]', '[(1,1),(5,1)]'),
             ('[(0,0),(1,0)]', '[(0,1),(1,1.0000000001)]'), ('[(0,0),(0,0)]', '[(1,1),(2,2)]'), ('[(0,0),(1,2)]', '[(0,0),(-2,1)]')) t(a, b)
ORDER BY a::text, b::text;

SELECT a, b, a ?|| b, a ?-| b, ?- a, ?| a, a = b, a # b, a <-> b
FROM (VALUES (line '{1,-1,0}', line '{2,-2,5}'), ('{1,-1,0}', '{1,1,0}'), ('{0,1,-1}', '{1,0,-1}'), ('{0,1,-1}', '{0,2,-2}'),
             ('{1,0,3}', '{1,0.00000000001,3}'), ('{3,4,5}', '{-4,3,1}')) t(a, b)
ORDER BY a::text, b::text;

-- Comparisons: areas, lengths, point counts, and the fuzzy epsilon.
SELECT a, b, a = b, a < b, a <= b, a > b, a >= b, a ~= b, a @> b
FROM (VALUES (box '(1,1),(0,0)', box '(2,0.5),(1,0)'), ('(1,1),(0,0)', '(1.00000000001,1),(0,0)'), ('(1,1),(0,0)', '(1.0000005,1),(0,0)'), ('(1,1),(0,0)', '(1.000002,1),(0,0)'),
             ('(1,1),(0,0)', '(1.001,1),(0,0)'), ('(1,1),(0,0)', '(3,3),(2,2)'), ('(1,1),(0,0)', '(4,4),(0,0)')) t(a, b)
ORDER BY a::text, b::text;

SELECT a, b, a = b, a <> b, a < b, a <= b, a > b, a >= b, a ~= b, a @> b, a && b
FROM (VALUES (circle '<(0,0),1>', circle '<(5,5),1>'), ('<(0,0),1>', '<(0,0),1.00000000001>'), ('<(0,0),1>', '<(0,0),1.0000009>'), ('<(0,0),1>', '<(0,0),1.0000011>'), ('<(0,0),1>', '<(0,0),2>'),
             ('<(0,0),1>', '<(1e-11,0),1>'), ('<(0,0),1>', '<(5e-7,5e-7),1>'), ('<(0,0),0>', '<(0,0),0>')) t(a, b)
ORDER BY a::text, b::text;

SELECT a, b, a = b, a <> b, a < b, a <= b, a > b, a >= b
FROM (VALUES (lseg '[(0,0),(3,4)]', lseg '[(1,1),(4,5)]'), ('[(0,0),(3,4)]', '[(3,4),(0,0)]'), ('[(0,0),(3,4)]', '[(0,0),(5,0)]'),
             ('[(0,0),(1,0)]', '[(0,0),(1.00000000001,0)]'), ('[(0,0),(1,0)]', '[(0,0),(1.000005,0)]'), ('[(0,0),(1,0)]', '[(0,0),(2,0)]')) t(a, b)
ORDER BY a::text, b::text;

SELECT a, b, a = b, a < b, a <= b, a > b, a >= b
FROM (VALUES (path '[(0,0),(1,1)]', path '((5,5),(6,6))'), ('[(0,0),(1,1),(2,2)]', '[(0,0),(1,1)]'), ('[(0,0)]', '((0,0),(1,0),(0,1))')) t(a, b)
ORDER BY a::text, b::text;

SELECT point '(1,1)' ~= point '(1.00000000001,1)', point '(1,1)' ~= point '(1.0000001,1)', point '(1,1)' ~= point '(1.000001,1)',
       point '(1,1)' ~= point '(1.0000011,1)', point '(1,1)' <> point '(1,1.00000000001)', point '(1,1)' <> point '(1,1.00001)',
       point '(0,0)' ~= point '(1e-11,-1e-11)', point '(0,0)' ~= point '(7e-7,-7e-7)', point '(1e20,0)' ~= point '(1.0000000000001e20,0)',
       point '(1,1)' <@ box '(0.9999995,0.9999995),(0,0)', point '(0,0.0000009)' <@ lseg '[(-1,0),(1,0)]',
       point '(0,0.000002)' <@ lseg '[(-1,0),(1,0)]', point '(5,5.0000009)' <@ circle '<(5,0),5>', box '(1,1),(0,0)' && box '(2,2),(1.0000009,1.0000009)',
       polygon '((0,0),(1,0),(0,1))' ~= polygon '((1,0),(0,1),(0,0))', polygon '((0,0),(1,0),(0,1))' ~= polygon '((0,0),(0,1),(1,0))',
       box '(1,1),(0,0)' ~= box '(0,0),(1,1)', circle '<(0,0),1>' ~= circle '<(0,0),1.00000000001>',
       point '(NaN,0)' ~= point '(NaN,0)', point '(Infinity,0)' ~= point '(Infinity,0)', point '(NaN,0)' <-> point '(0,0)',
       point '(Infinity,0)' <-> point '(0,0)', point '(Infinity,0)' <-> point '(Infinity,0)';

-- Degenerate shapes.
SELECT lseg '[(1,1),(1,1)]' <-> point '(4,5)', lseg '[(1,1),(1,1)]' # lseg '[(0,0),(2,2)]', ?- lseg '[(1,1),(1,1)]',
       ?| lseg '[(1,1),(1,1)]', @@ lseg '[(1,1),(1,1)]', box '(2,2),(2,2)' @> point '(2,2)', area(box '(2,2),(0,2)'),
       box '(2,2),(0,2)' && box '(1,3),(1,0)', circle '<(5,5),0>' @> point '(5,5)', circle '<(5,5),0>' <-> point '(8,9)',
       polygon '((4,4))' @> point '(4,4)', polygon '((1,1),(1,1),(1,1))' @> point '(1,1)', @@ polygon '((1,1),(1,1),(1,1))',
       circle(polygon '((0,0),(2,0),(2,2),(2,2),(0,2))'), line '{1,0,-2}' # line '{1,0,-3}', point '(2,7)' <-> line '{1,0,-2}',
       point '(2,7)' ## line '{1,0,-2}', slope(point '(1,1)', point '(1,5)'), slope(point '(1,1)', point '(5,1)'),
       slope(point '(1,1)', point '(1,1)'), length(path '[(3,3)]'), area(path '((0,0),(1,0),(0,0))');

-- Very large and very small coordinates.
SELECT point '(1e300,1e300)' <-> point '(-1e300,-1e300)', area(box '(1e150,1e150),(0,0)'), area(circle '<(0,0),1e150>'),
       point '(1e307,0)' + point '(1e307,0)', point '(1e-300,0)' * point '(1e-10,0)', length(lseg '[(0,0),(1e308,1e308)]'),
       point '(1e16,1)' <-> point '(1e16,0)', point '(9007199254740993,0)', point '(1e16,0)' ~= point(1e16 + 2, 0),
       @@ box '(1e308,1e308),(1e307,0)', circle(box '(1e300,1e300),(-1e300,-1e300)'), point '(1e-300,1e-300)' <-> point '(0,0)',
       box '(1e-300,1e-300),(0,0)' @> point '(5e-301,5e-301)', point '(1,1)' * point '(1e-200,1e-200)';

--@ error 22003
SELECT area(box '(1e300,1e300),(0,0)');

--@ error 22003
SELECT area(circle '<(0,0),1e200>');

--@ error 22003
SELECT point '(1e308,0)' + point '(1e308,0)';

--@ error 22003
SELECT point '(1e-320,0)' * point '(1e-10,0)';

--@ error 22003
SELECT point '(-1e308,1)' - point '(1e308,1)';

--@ error 22003
SELECT box '(1e308,1e308),(0,0)' * point '(10,0)';

-- Infinities and NaN in stored values.
SELECT id, p <-> point '(0,0)', b @> point '(0,0)', area(b), c @> point '(1,1)', pg @> point '(0.5,0.5)', s <-> point '(0,0)',
       l <-> point '(0,0)', op <-> point '(0,0)', @@ b, center(c), length(s)
FROM geo WHERE id > 1001 ORDER BY id;

-- No ordering and no equality for most of these types.
--@ error 42883
SELECT p FROM geo ORDER BY p LIMIT 1;

--@ error 42883
SELECT DISTINCT c FROM geo;

--@ error 42883
SELECT pg, count(*) FROM geo GROUP BY pg;

--@ error 42883
SELECT count(DISTINCT p) FROM geo;

--@ error 42883
SELECT p FROM geo UNION SELECT p FROM geo;

--@ error 42883
SELECT * FROM geo WHERE p IN (SELECT p FROM geo WHERE id = 1);

--@ error 42883
SELECT min(b) FROM geo;

-- Ordering by derived values, and aggregates of the coordinates.
SELECT id, p FROM geo WHERE id <= 300 ORDER BY p <-> point '(0,0)', id LIMIT 10;

SELECT id, b, area(b) FROM geo WHERE id <= 300 ORDER BY area(b) DESC, id LIMIT 8;

SELECT g / 50 AS band, count(*), box(point(min(p[0]), min(p[1])), point(max(p[0]), max(p[1]))) AS bounds,
       sum(area(b)), avg(radius(c)), max(length(s)), sum(npoints(pg)), array_agg(id ORDER BY id) FILTER (WHERE id % 25 = 0)
FROM geo, LATERAL (SELECT id AS g) x WHERE id <= 300 GROUP BY 1 ORDER BY 1;

SELECT bound_box(b, box '(0,0),(1,1)'), bound_box(b, b) FROM geo WHERE id IN (1, 2, 3, 1005) ORDER BY id;

-- COPY out and in, compared as text.
COPY (SELECT * FROM geo WHERE id % 60 = 0 OR id > 1001 ORDER BY id) TO STDOUT;
COPY (SELECT id, p, b, c, pg FROM geo WHERE id % 90 = 0 OR id > 1003 ORDER BY id) TO STDOUT (FORMAT csv, HEADER);

CREATE TABLE geo_copy (LIKE geo);
CREATE VIEW geo_diff AS
    (SELECT 'missing' AS side, id, p::text, l::text, s::text, b::text, op::text, cp::text, pg::text, c::text FROM geo
     EXCEPT SELECT 'missing', id, p::text, l::text, s::text, b::text, op::text, cp::text, pg::text, c::text FROM geo_copy)
    UNION ALL
    (SELECT 'extra', id, p::text, l::text, s::text, b::text, op::text, cp::text, pg::text, c::text FROM geo_copy
     EXCEPT SELECT 'extra', id, p::text, l::text, s::text, b::text, op::text, cp::text, pg::text, c::text FROM geo);

COPY geo TO '@RUN@/geo.txt';
COPY geo_copy FROM '@RUN@/geo.txt';
SELECT side, id FROM geo_diff ORDER BY side, id;

TRUNCATE geo_copy;
COPY geo TO '@RUN@/geo.csv' (FORMAT csv, HEADER);
COPY geo_copy FROM '@RUN@/geo.csv' (FORMAT csv, HEADER);
SELECT side, id FROM geo_diff ORDER BY side, id;

TRUNCATE geo_copy;
COPY geo TO '@RUN@/geo.bin' (FORMAT binary);
COPY geo_copy FROM '@RUN@/geo.bin' (FORMAT binary);
SELECT side, id FROM geo_diff ORDER BY side, id;
SELECT count(*), count(*) FILTER (WHERE g.p ~= c.p), count(*) FILTER (WHERE g.b ~= c.b), count(*) FILTER (WHERE g.pg ~= c.pg),
       count(*) FILTER (WHERE g.c ~= c.c), count(*) FILTER (WHERE g.l = c.l), count(*) FILTER (WHERE g.s = c.s)
FROM geo g JOIN geo_copy c USING (id);

COPY geo_copy (id, p, b, c) FROM STDIN;
2001	(1.5,2.5)	(3,4),(1,2)	<(0,0),2>
2002	\N	(0,0),(0,0)	<(1e-5,-1e5),0.125>
\.

SELECT id, p, b, c FROM geo_copy WHERE id > 2000 ORDER BY id;

--@ error 22P02
COPY geo_copy (id, p) FROM STDIN;
2003	(1,2)
2004	(1,2
\.

--@ error 22P02
COPY geo_copy (id, c) FROM STDIN (FORMAT csv);
2005,"<(0,0),1>"
2006,"<(0,0),-1>"
\.

-- Indexes: GiST and SP-GiST for points, boxes, polygons and circles; BRIN for boxes.
CREATE TABLE shapes (
    id    int PRIMARY KEY,
    pt    point,
    bx    box,
    poly  polygon,
    circ  circle
);

INSERT INTO shapes
SELECT g,
       point(g % 40 * 0.5, g / 40 * 0.75),
       box(point(g % 37 * 0.5, g % 23 * 0.4), point(g % 37 * 0.5 + 0.2 + g % 3, g % 23 * 0.4 + 0.3 + g % 2)),
       polygon(box(point(g % 29, g % 31 * 0.5), point(g % 29 + 1.5, g % 31 * 0.5 + 0.75 + g % 4))),
       circle(point(g % 19, g % 17), 0.25 + g % 5 * 0.5)
FROM generate_series(1, 1200) g;

INSERT INTO shapes VALUES (1201, '(5,5)', '(5,5),(5,5)', '((5,5),(6,5),(5,6))', '<(5,5),0>'),
                          (1202, NULL, NULL, NULL, NULL),
                          (1203, '(5,5)', '(6,6),(4,4)', '((4,4),(6,4),(6,6),(4,6))', '<(5,5),1>');

SET max_parallel_maintenance_workers = 0;
CREATE INDEX shapes_pt_gist ON shapes USING gist (pt);
CREATE INDEX shapes_bx_gist ON shapes USING gist (bx);
CREATE INDEX shapes_poly_gist ON shapes USING gist (poly);
CREATE INDEX shapes_circ_gist ON shapes USING gist (circ);
ANALYZE shapes;

CREATE TABLE probes (n int PRIMARY KEY, q point, qb box, qc circle, qp polygon);
INSERT INTO probes
SELECT k, point(k * 1.7 % 20, k * 2.3 % 12), box(point(k % 9, k % 7), point(k % 9 + 1 + k % 3, k % 7 + 0.5 + k % 2)),
       circle(point(k * 1.3 % 15, k * 0.9 % 9), 0.5 + k % 4), polygon(box(point(k % 11, k % 5), point(k % 11 + 2, k % 5 + 1)))
FROM generate_series(1, 12) k;

CREATE VIEW questions AS
    SELECT n, 'pt <@ qb' AS op, s.id FROM probes, shapes s WHERE s.pt <@ qb
    UNION ALL SELECT n, 'pt <@ qc', s.id FROM probes, shapes s WHERE s.pt <@ qc
    UNION ALL SELECT n, 'pt <@ qp', s.id FROM probes, shapes s WHERE s.pt <@ qp
    UNION ALL SELECT n, 'pt << q', s.id FROM probes, shapes s WHERE s.pt << q AND s.pt <^ q
    UNION ALL SELECT n, 'pt ~= q', s.id FROM probes, shapes s WHERE s.pt ~= point(round(q[0]), round(q[1]) * 0.75)
    UNION ALL SELECT n, 'bx && qb', s.id FROM probes, shapes s WHERE s.bx && qb
    UNION ALL SELECT n, 'bx @> q', s.id FROM probes, shapes s WHERE s.bx @> q
    UNION ALL SELECT n, 'bx <@ qb', s.id FROM probes, shapes s WHERE s.bx <@ box(qb[0] + point(2, 2), qb[1] - point(1, 1))
    UNION ALL SELECT n, 'bx &< qb', s.id FROM probes, shapes s WHERE s.bx &< qb AND s.bx |&> qb
    UNION ALL SELECT n, 'bx >> qb', s.id FROM probes, shapes s WHERE s.bx >> qb AND s.bx <<| qb
    UNION ALL SELECT n, 'bx ~= qb', s.id FROM probes, shapes s WHERE s.bx ~= box(point(n % 37 * 0.5, n % 23 * 0.4), point(n % 37 * 0.5 + 0.2 + n % 3, n % 23 * 0.4 + 0.3 + n % 2))
    UNION ALL SELECT n, 'poly && qp', s.id FROM probes, shapes s WHERE s.poly && qp
    UNION ALL SELECT n, 'poly @> q', s.id FROM probes, shapes s WHERE s.poly @> q
    UNION ALL SELECT n, 'poly <@ qp', s.id FROM probes, shapes s WHERE s.poly <@ polygon(box(qb[0] + point(2, 2), qb[1] - point(2, 2)))
    UNION ALL SELECT n, 'poly &> qp', s.id FROM probes, shapes s WHERE s.poly &> qp AND s.poly &<| qp
    UNION ALL SELECT n, 'circ && qc', s.id FROM probes, shapes s WHERE s.circ && qc
    UNION ALL SELECT n, 'circ @> q', s.id FROM probes, shapes s WHERE s.circ @> q
    UNION ALL SELECT n, 'circ <@ qc', s.id FROM probes, shapes s WHERE s.circ <@ circle(@@ qc, radius(qc) + 2)
    UNION ALL SELECT n, 'circ |>> qc', s.id FROM probes, shapes s WHERE s.circ |>> qc AND s.circ << qc;

CREATE TABLE answers_seq AS SELECT * FROM questions ORDER BY n, op, id;
SELECT op, count(*), sum(id), min(n), max(n) FROM answers_seq GROUP BY op ORDER BY op;

SET enable_seqscan = off;
SET enable_hashjoin = off;
SET enable_mergejoin = off;

EXPLAIN (COSTS OFF) SELECT id FROM shapes WHERE pt <@ box '(5,5),(2,2)';
EXPLAIN (COSTS OFF) SELECT id FROM shapes WHERE bx && box '(5,5),(2,2)';
EXPLAIN (COSTS OFF) SELECT id FROM shapes WHERE poly @> point '(3,3)';
EXPLAIN (COSTS OFF) SELECT id FROM shapes WHERE circ <@ circle '<(5,5),3>';
EXPLAIN (COSTS OFF) SELECT n, s.id FROM probes, shapes s WHERE s.bx && qb;

CREATE TABLE answers_gist AS SELECT * FROM questions ORDER BY n, op, id;
(SELECT * FROM answers_seq EXCEPT SELECT * FROM answers_gist) UNION ALL (SELECT * FROM answers_gist EXCEPT SELECT * FROM answers_seq);

-- Nearest neighbours through the index, ties broken by the key.
EXPLAIN (COSTS OFF) SELECT id FROM shapes ORDER BY pt <-> point '(5,5)' LIMIT 5;
SELECT id, pt, pt <-> point '(5,5)' AS d FROM shapes ORDER BY pt <-> point '(5,5)', id LIMIT 12;
SELECT id, bx, bx <-> point '(3.3,7.1)' FROM shapes ORDER BY bx <-> point '(3.3,7.1)', id LIMIT 10;
SELECT id, poly <-> point '(10.2,2.7)' FROM shapes ORDER BY poly <-> point '(10.2,2.7)', id LIMIT 10;
SELECT id, circ <-> point '(-1,-1)' FROM shapes ORDER BY circ <-> point '(-1,-1)', id LIMIT 10;
EXPLAIN (COSTS OFF) SELECT id FROM shapes WHERE pt <@ box '(10,10),(0,0)' ORDER BY pt <-> point '(5,5)' LIMIT 3;
SELECT id, pt FROM shapes WHERE pt <@ box '(10,10),(0,0)' ORDER BY pt <-> point '(5,5)', id LIMIT 6;

CREATE TABLE knn_gist AS
SELECT n, k.id, k.rk FROM probes, LATERAL (SELECT id, row_number() OVER (ORDER BY pt <-> q, id) AS rk
                                           FROM shapes WHERE pt IS NOT NULL ORDER BY pt <-> q, id LIMIT 7) k;
RESET enable_seqscan;
RESET enable_hashjoin;
RESET enable_mergejoin;
CREATE TABLE knn_seq AS
SELECT n, k.id, k.rk FROM probes, LATERAL (SELECT id, row_number() OVER (ORDER BY pt <-> q, id) AS rk
                                           FROM shapes WHERE pt IS NOT NULL ORDER BY pt <-> q, id LIMIT 7) k;
(SELECT * FROM knn_seq EXCEPT SELECT * FROM knn_gist) UNION ALL (SELECT * FROM knn_gist EXCEPT SELECT * FROM knn_seq);
SELECT n, array_agg(id ORDER BY rk) FROM knn_seq GROUP BY n ORDER BY n;

-- SP-GiST: quad tree and k-d tree for points, boxes and polygons.
DROP INDEX shapes_pt_gist, shapes_bx_gist, shapes_poly_gist;
CREATE INDEX shapes_pt_quad ON shapes USING spgist (pt quad_point_ops);
CREATE INDEX shapes_bx_spgist ON shapes USING spgist (bx);
CREATE INDEX shapes_poly_spgist ON shapes USING spgist (poly);
SET enable_seqscan = off;
SET enable_hashjoin = off;
SET enable_mergejoin = off;
EXPLAIN (COSTS OFF) SELECT id FROM shapes WHERE pt <@ box '(5,5),(2,2)';
EXPLAIN (COSTS OFF) SELECT id FROM shapes WHERE poly && polygon '((0,0),(3,0),(0,3))';
EXPLAIN (COSTS OFF) SELECT id FROM shapes ORDER BY pt <-> point '(5,5)' LIMIT 5;
CREATE TABLE answers_spgist AS SELECT * FROM questions ORDER BY n, op, id;
(SELECT * FROM answers_seq EXCEPT SELECT * FROM answers_spgist) UNION ALL (SELECT * FROM answers_spgist EXCEPT SELECT * FROM answers_seq);
SELECT id, pt FROM shapes ORDER BY pt <-> point '(7.3,4.4)', id LIMIT 8;
SELECT id, bx <-> point '(3.3,7.1)' FROM shapes ORDER BY bx <-> point '(3.3,7.1)', id LIMIT 6;

DROP INDEX shapes_pt_quad;
CREATE INDEX shapes_pt_kd ON shapes USING spgist (pt kd_point_ops);
EXPLAIN (COSTS OFF) SELECT id FROM shapes WHERE pt >^ point '(3,8)';
CREATE TABLE answers_kd AS SELECT * FROM questions ORDER BY n, op, id;
(SELECT * FROM answers_seq EXCEPT SELECT * FROM answers_kd) UNION ALL (SELECT * FROM answers_kd EXCEPT SELECT * FROM answers_seq);
SELECT id, pt FROM shapes WHERE pt >^ point '(3,8)' AND pt <<| point '(10,8.75)' ORDER BY id LIMIT 10;
SELECT id, pt FROM shapes ORDER BY pt <-> point '(7.3,4.4)', id LIMIT 8;

-- BRIN inclusion for boxes.
DROP INDEX shapes_bx_spgist;
CREATE INDEX shapes_bx_brin ON shapes USING brin (bx box_inclusion_ops) WITH (pages_per_range = 2);
EXPLAIN (COSTS OFF) SELECT id FROM shapes WHERE bx && box '(5,5),(2,2)';
CREATE TABLE answers_brin AS SELECT * FROM questions WHERE op LIKE 'bx%' ORDER BY n, op, id;
(SELECT * FROM answers_seq WHERE op LIKE 'bx%' EXCEPT SELECT * FROM answers_brin)
UNION ALL (SELECT * FROM answers_brin EXCEPT SELECT * FROM answers_seq WHERE op LIKE 'bx%');
RESET enable_seqscan;
RESET enable_hashjoin;
RESET enable_mergejoin;

--@ error 42704
CREATE INDEX shapes_circ_spgist ON shapes USING spgist (circ);

--@ error 42704
CREATE INDEX shapes_pt_btree ON shapes (pt);

--@ error 42704
CREATE INDEX shapes_bx_hash ON shapes USING hash (bx);

-- Changes go through the indexes.
UPDATE shapes SET pt = pt + point '(100,100)', bx = bx + point '(100,100)', poly = polygon(box(poly) + point '(100,100)'),
                  circ = circ * point '(2,0)'
WHERE id % 50 = 0;
DELETE FROM shapes WHERE id % 97 = 0;
SET enable_seqscan = off;
SELECT id, pt FROM shapes WHERE pt <@ box '(200,200),(50,50)' ORDER BY id;
SELECT id FROM shapes WHERE bx && box '(200,200),(50,50)' ORDER BY id;
SELECT id FROM shapes WHERE poly && polygon '((50,50),(200,50),(200,200))' ORDER BY id;
SELECT id, circ FROM shapes WHERE circ @> point '(24,32)' ORDER BY id;
CREATE TABLE answers_after AS SELECT * FROM questions ORDER BY n, op, id;
RESET enable_seqscan;
CREATE TABLE answers_after_seq AS SELECT * FROM questions ORDER BY n, op, id;
(SELECT * FROM answers_after_seq EXCEPT SELECT * FROM answers_after) UNION ALL (SELECT * FROM answers_after EXCEPT SELECT * FROM answers_after_seq);

-- A spatial story on a grid: parks (convex and concave polygons), wells (points),
-- roads (paths), service areas (circles), lots (boxes).
CREATE TABLE parks (name text PRIMARY KEY, area polygon);
INSERT INTO parks VALUES
    ('square',   '((0,0),(10,0),(10,10),(0,10))'),
    ('triangle', '((20,0),(30,0),(25,8))'),
    ('ell',      '((40,0),(50,0),(50,3),(43,3),(43,10),(40,10))'),
    ('star',     '((60,5),(63,6),(65,10),(66,6),(70,5),(66,4),(65,0),(63,4))'),
    ('hexagon',  NULL);
UPDATE parks SET area = polygon(6, circle '<(85,5),5>') WHERE name = 'hexagon';

CREATE TABLE wells (id int PRIMARY KEY, at point);
INSERT INTO wells SELECT g, point(g % 18 * 5 + 1.25, g / 18 * 1.5 + 0.5) FROM generate_series(0, 125) g;

SELECT p.name, count(w.id), array_agg(w.id ORDER BY w.id) FILTER (WHERE w.id % 4 = 0)
FROM parks p LEFT JOIN wells w ON p.area @> w.at GROUP BY p.name ORDER BY p.name;

-- The concave parts: points inside the bounding box but outside the polygon.
SELECT p.name, w.id, w.at FROM parks p JOIN wells w ON box(p.area) @> w.at AND NOT p.area @> w.at
WHERE p.name IN ('ell', 'star') ORDER BY p.name, w.id LIMIT 20;

SELECT name, area(path(area)), length(path(area)), @@ area, box(area), circle(area), npoints(area) FROM parks ORDER BY name;

-- The nearest wells outside each park, by distance to the polygon's edge.
SELECT p.name, w.id, w.at, p.area <-> w.at
FROM parks p CROSS JOIN LATERAL (SELECT id, at FROM wells WHERE NOT p.area @> at ORDER BY p.area <-> at, id LIMIT 3) w
ORDER BY p.name, p.area <-> w.at, w.id;

-- Roads as open paths: lengths, crossings, distances.
CREATE TABLE roads (name text PRIMARY KEY, route path);
INSERT INTO roads VALUES
    ('main',   '[(-5,5),(35,5),(95,5)]'),
    ('north',  '[(5,-5),(5,15)]'),
    ('zigzag', '[(0,12),(10,20),(20,12),(30,20),(40,12)]'),
    ('ring',   '((60,-2),(72,-2),(72,12),(60,12))'),
    ('short',  '[(100,100),(101,101)]');

SELECT a.name, b.name, a.route ?# b.route, a.route <-> b.route
FROM roads a JOIN roads b ON a.name < b.name ORDER BY a.name, b.name;

SELECT name, length(route), npoints(route), isopen(route), route + point '(1,1)', popen(route), pclose(route) FROM roads ORDER BY name;

SELECT r.name, p.name, r.route <-> (@@ p.area) FROM roads r, parks p WHERE r.name IN ('main', 'zigzag') ORDER BY r.name, p.name;

-- Service areas and lots.
CREATE TABLE services (id int PRIMARY KEY, reach circle);
INSERT INTO services SELECT g, circle(point(g * 9.5 % 95, g * 3.5 % 14), 2 + g % 4) FROM generate_series(1, 14) g;

CREATE TABLE lots (id int PRIMARY KEY, plot box);
INSERT INTO lots SELECT g, box(point(g % 12 * 8, g / 12 * 4), point(g % 12 * 8 + 6, g / 12 * 4 + 3)) FROM generate_series(0, 47) g;

SELECT s.id, s.reach,
       (SELECT array_agg(l.id ORDER BY l.id) FROM lots l WHERE (s.reach <-> polygon(l.plot)) = 0) AS lots_touched,
       (SELECT array_agg(l.id ORDER BY l.id) FROM lots l WHERE circle(l.plot) && s.reach) AS circles_overlap,
       (SELECT count(*) FROM wells WHERE s.reach @> at) AS wells_served,
       (SELECT min(id) FROM wells WHERE at <@ s.reach) AS first_well
FROM services s ORDER BY s.id;

SELECT l.id, l.plot, bound_box(l.plot, box(s.reach)), l.plot # box(s.reach)
FROM lots l JOIN services s ON l.plot && box(s.reach) WHERE s.id = 3 ORDER BY l.id;

SELECT l.id, (SELECT array_agg(p.name ORDER BY p.name) FROM parks p WHERE polygon(l.plot) && p.area) FROM lots l
WHERE EXISTS (SELECT FROM parks p WHERE polygon(l.plot) && p.area) ORDER BY l.id;

-- The index answers once more, after the story: rebuild the GiST and
-- SP-GiST indexes last, since their pages depend on a random tie-break.
SELECT indexrelid::regclass, indisvalid FROM pg_index WHERE indrelid = 'shapes'::regclass ORDER BY 1::text;
REINDEX INDEX shapes_circ_gist;
REINDEX INDEX shapes_poly_spgist;
REINDEX INDEX shapes_pt_kd;

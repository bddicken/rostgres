-- GENERATED FILE: do not edit by hand.
-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with
--     python3 compat/behavior/gen/catalog.py --oracle .oracle/install
-- Casts by the category of the source type, geometric (1 of 1): 121 statements.
-- From box -> circle to polygon -> point.
--@ errors unchecked

CREATE TEMP TABLE gen_cast_polygon (c polygon);
CREATE TEMP TABLE gen_cast_box (c box);
CREATE TEMP TABLE gen_cast_path (c path);

-- box -> circle
SELECT CAST(NULL::box AS circle);
SELECT CAST('(1,1),(0,0)'::box AS circle);
SELECT CAST('(0,0),(0,0)'::box AS circle);
SELECT CAST('(2,2),(-1,-3)'::box AS circle);
SELECT CAST('(3,4),(1,2)'::box AS circle);
SELECT CAST('(Infinity,Infinity),(-Infinity,-Infinity)'::box AS circle);
SELECT CAST('(NaN,1),(0,0)'::box AS circle);
-- box -> lseg
SELECT CAST(NULL::box AS lseg);
SELECT CAST('(1,1),(0,0)'::box AS lseg);
SELECT CAST('(0,0),(0,0)'::box AS lseg);
SELECT CAST('(2,2),(-1,-3)'::box AS lseg);
SELECT CAST('(3,4),(1,2)'::box AS lseg);
SELECT CAST('(Infinity,Infinity),(-Infinity,-Infinity)'::box AS lseg);
SELECT CAST('(NaN,1),(0,0)'::box AS lseg);
-- box -> point
SELECT CAST(NULL::box AS point);
SELECT CAST('(1,1),(0,0)'::box AS point);
SELECT CAST('(0,0),(0,0)'::box AS point);
SELECT CAST('(2,2),(-1,-3)'::box AS point);
SELECT CAST('(3,4),(1,2)'::box AS point);
SELECT CAST('(Infinity,Infinity),(-Infinity,-Infinity)'::box AS point);
SELECT CAST('(NaN,1),(0,0)'::box AS point);
-- box -> polygon
SELECT CAST(NULL::box AS polygon);
SELECT CAST('(1,1),(0,0)'::box AS polygon);
SELECT CAST('(0,0),(0,0)'::box AS polygon);
SELECT CAST('(2,2),(-1,-3)'::box AS polygon);
SELECT CAST('(3,4),(1,2)'::box AS polygon);
SELECT CAST('(Infinity,Infinity),(-Infinity,-Infinity)'::box AS polygon);
SELECT CAST('(NaN,1),(0,0)'::box AS polygon);
INSERT INTO gen_cast_polygon VALUES (NULL::box) RETURNING c;
INSERT INTO gen_cast_polygon VALUES ('(1,1),(0,0)'::box) RETURNING c;
INSERT INTO gen_cast_polygon VALUES ('(0,0),(0,0)'::box) RETURNING c;
INSERT INTO gen_cast_polygon VALUES ('(2,2),(-1,-3)'::box) RETURNING c;
INSERT INTO gen_cast_polygon VALUES ('(3,4),(1,2)'::box) RETURNING c;
INSERT INTO gen_cast_polygon VALUES ('(Infinity,Infinity),(-Infinity,-Infinity)'::box) RETURNING c;
INSERT INTO gen_cast_polygon VALUES ('(NaN,1),(0,0)'::box) RETURNING c;
-- circle -> box
SELECT CAST(NULL::circle AS box);
SELECT CAST('<(0,0),1>'::circle AS box);
SELECT CAST('<(1,2),0>'::circle AS box);
SELECT CAST('<(3,4),5>'::circle AS box);
SELECT CAST('((1,1),2)'::circle AS box);
SELECT CAST('<(0,0),Infinity>'::circle AS box);
SELECT CAST('<(NaN,0),1>'::circle AS box);
-- circle -> point
SELECT CAST(NULL::circle AS point);
SELECT CAST('<(0,0),1>'::circle AS point);
SELECT CAST('<(1,2),0>'::circle AS point);
SELECT CAST('<(3,4),5>'::circle AS point);
SELECT CAST('((1,1),2)'::circle AS point);
SELECT CAST('<(0,0),Infinity>'::circle AS point);
SELECT CAST('<(NaN,0),1>'::circle AS point);
-- circle -> polygon
SELECT CAST(NULL::circle AS polygon);
SELECT CAST('<(0,0),1>'::circle AS polygon);
SELECT CAST('<(1,2),0>'::circle AS polygon);
SELECT CAST('<(3,4),5>'::circle AS polygon);
SELECT CAST('((1,1),2)'::circle AS polygon);
SELECT CAST('<(0,0),Infinity>'::circle AS polygon);
SELECT CAST('<(NaN,0),1>'::circle AS polygon);
-- lseg -> point
SELECT CAST(NULL::lseg AS point);
SELECT CAST('[(0,0),(1,1)]'::lseg AS point);
SELECT CAST('[(0,0),(0,0)]'::lseg AS point);
SELECT CAST('[(1,2),(3,4)]'::lseg AS point);
SELECT CAST('[(-1,5),(2,-3)]'::lseg AS point);
SELECT CAST('[(0,0),(Infinity,1)]'::lseg AS point);
SELECT CAST('[(NaN,0),(1,1)]'::lseg AS point);
-- path -> polygon
SELECT CAST(NULL::path AS polygon);
SELECT CAST('((0,0),(1,1),(2,0))'::path AS polygon);
SELECT CAST('[(0,0),(1,1)]'::path AS polygon);
SELECT CAST('((0,0))'::path AS polygon);
SELECT CAST('[(0,0),(3,4),(6,0),(3,-4)]'::path AS polygon);
SELECT CAST('((1,1),(2,2),(3,1))'::path AS polygon);
INSERT INTO gen_cast_polygon VALUES (NULL::path) RETURNING c;
INSERT INTO gen_cast_polygon VALUES ('((0,0),(1,1),(2,0))'::path) RETURNING c;
INSERT INTO gen_cast_polygon VALUES ('[(0,0),(1,1)]'::path) RETURNING c;
INSERT INTO gen_cast_polygon VALUES ('((0,0))'::path) RETURNING c;
INSERT INTO gen_cast_polygon VALUES ('[(0,0),(3,4),(6,0),(3,-4)]'::path) RETURNING c;
INSERT INTO gen_cast_polygon VALUES ('((1,1),(2,2),(3,1))'::path) RETURNING c;
-- point -> box
SELECT CAST(NULL::point AS box);
SELECT CAST('(0,0)'::point AS box);
SELECT CAST('(1.5,-2.5)'::point AS box);
SELECT CAST('(1e+300,-1e+300)'::point AS box);
SELECT CAST('(NaN,NaN)'::point AS box);
SELECT CAST('(Infinity,-Infinity)'::point AS box);
SELECT CAST('(3,4)'::point AS box);
SELECT CAST('(-0,0)'::point AS box);
INSERT INTO gen_cast_box VALUES (NULL::point) RETURNING c;
INSERT INTO gen_cast_box VALUES ('(0,0)'::point) RETURNING c;
INSERT INTO gen_cast_box VALUES ('(1.5,-2.5)'::point) RETURNING c;
INSERT INTO gen_cast_box VALUES ('(1e+300,-1e+300)'::point) RETURNING c;
INSERT INTO gen_cast_box VALUES ('(NaN,NaN)'::point) RETURNING c;
INSERT INTO gen_cast_box VALUES ('(Infinity,-Infinity)'::point) RETURNING c;
INSERT INTO gen_cast_box VALUES ('(3,4)'::point) RETURNING c;
INSERT INTO gen_cast_box VALUES ('(-0,0)'::point) RETURNING c;
-- polygon -> box
SELECT CAST(NULL::polygon AS box);
SELECT CAST('((0,0),(1,1),(2,0))'::polygon AS box);
SELECT CAST('((0,0))'::polygon AS box);
SELECT CAST('((0,0),(0,1),(1,1),(1,0))'::polygon AS box);
SELECT CAST('((0,0),(2,2),(4,0),(2,-2))'::polygon AS box);
SELECT CAST('((1,1),(3,3),(5,1))'::polygon AS box);
-- polygon -> circle
SELECT CAST(NULL::polygon AS circle);
SELECT CAST('((0,0),(1,1),(2,0))'::polygon AS circle);
SELECT CAST('((0,0))'::polygon AS circle);
SELECT CAST('((0,0),(0,1),(1,1),(1,0))'::polygon AS circle);
SELECT CAST('((0,0),(2,2),(4,0),(2,-2))'::polygon AS circle);
SELECT CAST('((1,1),(3,3),(5,1))'::polygon AS circle);
-- polygon -> path
SELECT CAST(NULL::polygon AS path);
SELECT CAST('((0,0),(1,1),(2,0))'::polygon AS path);
SELECT CAST('((0,0))'::polygon AS path);
SELECT CAST('((0,0),(0,1),(1,1),(1,0))'::polygon AS path);
SELECT CAST('((0,0),(2,2),(4,0),(2,-2))'::polygon AS path);
SELECT CAST('((1,1),(3,3),(5,1))'::polygon AS path);
INSERT INTO gen_cast_path VALUES (NULL::polygon) RETURNING c;
INSERT INTO gen_cast_path VALUES ('((0,0),(1,1),(2,0))'::polygon) RETURNING c;
INSERT INTO gen_cast_path VALUES ('((0,0))'::polygon) RETURNING c;
INSERT INTO gen_cast_path VALUES ('((0,0),(0,1),(1,1),(1,0))'::polygon) RETURNING c;
INSERT INTO gen_cast_path VALUES ('((0,0),(2,2),(4,0),(2,-2))'::polygon) RETURNING c;
INSERT INTO gen_cast_path VALUES ('((1,1),(3,3),(5,1))'::polygon) RETURNING c;
-- polygon -> point
SELECT CAST(NULL::polygon AS point);
SELECT CAST('((0,0),(1,1),(2,0))'::polygon AS point);
SELECT CAST('((0,0))'::polygon AS point);
SELECT CAST('((0,0),(0,1),(1,1),(1,0))'::polygon AS point);
SELECT CAST('((0,0),(2,2),(4,0),(2,-2))'::polygon AS point);
SELECT CAST('((1,1),(3,3),(5,1))'::polygon AS point);

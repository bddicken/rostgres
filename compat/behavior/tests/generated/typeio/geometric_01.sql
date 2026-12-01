-- GENERATED FILE: do not edit by hand.
-- Made by compat/behavior/gen/catalog.py from the oracle's catalog; regenerate with
--     python3 compat/behavior/gen/catalog.py --oracle .oracle/install
-- Type input and output by category, geometric (1 of 1): 504 statements.
-- From box to polygon.
--@ errors unchecked

-- box
SELECT '(1,1),(0,0)'::box;
--@ binary
SELECT '(1,1),(0,0)'::box;
SELECT '(1,1),(0,0)'::box::text::box = '(1,1),(0,0)'::box;
SELECT pg_catalog.box_send('(1,1),(0,0)'::box);
SELECT '(0,0),(0,0)'::box;
--@ binary
SELECT '(0,0),(0,0)'::box;
SELECT '(0,0),(0,0)'::box::text::box = '(0,0),(0,0)'::box;
SELECT pg_catalog.box_send('(0,0),(0,0)'::box);
SELECT '(2,2),(-1,-3)'::box;
--@ binary
SELECT '(2,2),(-1,-3)'::box;
SELECT '(2,2),(-1,-3)'::box::text::box = '(2,2),(-1,-3)'::box;
SELECT pg_catalog.box_send('(2,2),(-1,-3)'::box);
SELECT '(3,4),(1,2)'::box;
--@ binary
SELECT '(3,4),(1,2)'::box;
SELECT '(3,4),(1,2)'::box::text::box = '(3,4),(1,2)'::box;
SELECT pg_catalog.box_send('(3,4),(1,2)'::box);
SELECT '(Infinity,Infinity),(-Infinity,-Infinity)'::box;
--@ binary
SELECT '(Infinity,Infinity),(-Infinity,-Infinity)'::box;
SELECT '(Infinity,Infinity),(-Infinity,-Infinity)'::box::text::box = '(Infinity,Infinity),(-Infinity,-Infinity)'::box;
SELECT pg_catalog.box_send('(Infinity,Infinity),(-Infinity,-Infinity)'::box);
SELECT '(NaN,1),(0,0)'::box;
--@ binary
SELECT '(NaN,1),(0,0)'::box;
SELECT '(NaN,1),(0,0)'::box::text::box = '(NaN,1),(0,0)'::box;
SELECT pg_catalog.box_send('(NaN,1),(0,0)'::box);
SELECT ''::box;
SELECT ' '::box;
SELECT 'garbage'::box;
SELECT E'\x01'::box;
SELECT '(1,1)'::box;
SELECT '(1,1),(0,0),(2,2)'::box;
SELECT '((1,1),(0,0)'::box;
SELECT '(1,1),(0,0) x'::box;
SELECT '(0,0)'::box;
SELECT '(0,0),(0,0) x'::box;
SELECT '(2,2),'::box;
SELECT '(2,2),(-1,-3) x'::box;
SELECT '(3,4)'::box;
SELECT '(3,4),(1,2) x'::box;
SELECT '(Infinity,Infinity),'::box;
SELECT '(Infinity,Infinity),(-Infinity,-Infinity) x'::box;
SELECT '(NaN,1'::box;
SELECT '(NaN,1),(0,0) x'::box;
SELECT '(0,0),(0,0)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::box;
SELECT * FROM pg_catalog.pg_input_error_info('(1,1),(0,0)', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('(0,0),(0,0)', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('(2,2),(-1,-3)', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('(3,4),(1,2)', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('(Infinity,Infinity),(-Infinity,-Infinity)', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('(NaN,1),(0,0)', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('(1,1)', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('(1,1),(0,0),(2,2)', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('((1,1),(0,0)', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('(1,1),(0,0) x', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('(0,0)', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('(0,0),(0,0) x', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('(2,2),', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('(2,2),(-1,-3) x', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('(3,4)', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('(3,4),(1,2) x', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('(Infinity,Infinity),', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('(Infinity,Infinity),(-Infinity,-Infinity) x', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('(NaN,1', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('(NaN,1),(0,0) x', 'pg_catalog.box');
SELECT * FROM pg_catalog.pg_input_error_info('(0,0),(0,0)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.box');
--@ binary
SELECT NULL::box;
-- circle
SELECT '<(0,0),1>'::circle;
--@ binary
SELECT '<(0,0),1>'::circle;
SELECT '<(0,0),1>'::circle::text::circle = '<(0,0),1>'::circle;
SELECT pg_catalog.circle_send('<(0,0),1>'::circle);
SELECT '<(1,2),0>'::circle;
--@ binary
SELECT '<(1,2),0>'::circle;
SELECT '<(1,2),0>'::circle::text::circle = '<(1,2),0>'::circle;
SELECT pg_catalog.circle_send('<(1,2),0>'::circle);
SELECT '<(3,4),5>'::circle;
--@ binary
SELECT '<(3,4),5>'::circle;
SELECT '<(3,4),5>'::circle::text::circle = '<(3,4),5>'::circle;
SELECT pg_catalog.circle_send('<(3,4),5>'::circle);
SELECT '((1,1),2)'::circle;
--@ binary
SELECT '((1,1),2)'::circle;
SELECT '((1,1),2)'::circle::text::circle = '((1,1),2)'::circle;
SELECT pg_catalog.circle_send('((1,1),2)'::circle);
SELECT '<(0,0),Infinity>'::circle;
--@ binary
SELECT '<(0,0),Infinity>'::circle;
SELECT '<(0,0),Infinity>'::circle::text::circle = '<(0,0),Infinity>'::circle;
SELECT pg_catalog.circle_send('<(0,0),Infinity>'::circle);
SELECT '<(NaN,0),1>'::circle;
--@ binary
SELECT '<(NaN,0),1>'::circle;
SELECT '<(NaN,0),1>'::circle::text::circle = '<(NaN,0),1>'::circle;
SELECT pg_catalog.circle_send('<(NaN,0),1>'::circle);
SELECT ''::circle;
SELECT ' '::circle;
SELECT 'garbage'::circle;
SELECT E'\x01'::circle;
SELECT '<(0,0),-1>'::circle;
SELECT '<(0,0)>'::circle;
SELECT '<(0,0),1> x'::circle;
SELECT '<(0,0),1'::circle;
SELECT '1,2,3'::circle;
SELECT '<(0,'::circle;
SELECT '<(1,'::circle;
SELECT '<(1,2),0> x'::circle;
SELECT '<(3,'::circle;
SELECT '<(3,4),5> x'::circle;
SELECT '((1,'::circle;
SELECT '((1,1),2) x'::circle;
SELECT '<(0,0),I'::circle;
SELECT '<(0,0),Infinity> x'::circle;
SELECT '<(NaN'::circle;
SELECT '<(NaN,0),1> x'::circle;
SELECT '<(1,2),0>                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::circle;
SELECT * FROM pg_catalog.pg_input_error_info('<(0,0),1>', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('<(1,2),0>', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('<(3,4),5>', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('((1,1),2)', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('<(0,0),Infinity>', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('<(NaN,0),1>', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('<(0,0),-1>', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('<(0,0)>', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('<(0,0),1> x', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('<(0,0),1', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('1,2,3', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('<(0,', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('<(1,', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('<(1,2),0> x', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('<(3,', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('<(3,4),5> x', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('((1,', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('((1,1),2) x', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('<(0,0),I', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('<(0,0),Infinity> x', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('<(NaN', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('<(NaN,0),1> x', 'pg_catalog.circle');
SELECT * FROM pg_catalog.pg_input_error_info('<(1,2),0>                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.circle');
--@ binary
SELECT NULL::circle;
-- line
SELECT '{1,-1,0}'::line;
--@ binary
SELECT '{1,-1,0}'::line;
SELECT '{1,-1,0}'::line::text::line = '{1,-1,0}'::line;
SELECT pg_catalog.line_send('{1,-1,0}'::line);
SELECT '{0,1,-2}'::line;
--@ binary
SELECT '{0,1,-2}'::line;
SELECT '{0,1,-2}'::line::text::line = '{0,1,-2}'::line;
SELECT pg_catalog.line_send('{0,1,-2}'::line);
SELECT '{1,0,3}'::line;
--@ binary
SELECT '{1,0,3}'::line;
SELECT '{1,0,3}'::line::text::line = '{1,0,3}'::line;
SELECT pg_catalog.line_send('{1,0,3}'::line);
SELECT '[(0,0),(1,1)]'::line;
--@ binary
SELECT '[(0,0),(1,1)]'::line;
SELECT '[(0,0),(1,1)]'::line::text::line = '[(0,0),(1,1)]'::line;
SELECT pg_catalog.line_send('[(0,0),(1,1)]'::line);
SELECT '{1,2,NaN}'::line;
--@ binary
SELECT '{1,2,NaN}'::line;
SELECT '{1,2,NaN}'::line::text::line = '{1,2,NaN}'::line;
SELECT pg_catalog.line_send('{1,2,NaN}'::line);
SELECT '{2,-2,0}'::line;
--@ binary
SELECT '{2,-2,0}'::line;
SELECT '{2,-2,0}'::line::text::line = '{2,-2,0}'::line;
SELECT pg_catalog.line_send('{2,-2,0}'::line);
SELECT ''::line;
SELECT ' '::line;
SELECT 'garbage'::line;
SELECT E'\x01'::line;
SELECT '{0,0,1}'::line;
SELECT '{1,1}'::line;
SELECT '[(0,0),(0,0)]'::line;
SELECT '{1,1,1,1}'::line;
SELECT '{a,b,c}'::line;
SELECT '{1,-'::line;
SELECT '{1,-1,0} x'::line;
SELECT '{0,1'::line;
SELECT '{0,1,-2} x'::line;
SELECT '{1,'::line;
SELECT '{1,0,3} x'::line;
SELECT '[(0,0)'::line;
SELECT '[(0,0),(1,1)] x'::line;
SELECT '{1,2'::line;
SELECT '{1,2,NaN} x'::line;
SELECT '{2,-'::line;
SELECT '{2,-2,0} x'::line;
SELECT '{0,1,-2}                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::line;
SELECT * FROM pg_catalog.pg_input_error_info('{1,-1,0}', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('{0,1,-2}', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('{1,0,3}', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(1,1)]', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('{1,2,NaN}', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('{2,-2,0}', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('{0,0,1}', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('{1,1}', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(0,0)]', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('{1,1,1,1}', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('{a,b,c}', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('{1,-', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('{1,-1,0} x', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('{0,1', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('{0,1,-2} x', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('{1,', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('{1,0,3} x', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0)', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(1,1)] x', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('{1,2', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('{1,2,NaN} x', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('{2,-', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('{2,-2,0} x', 'pg_catalog.line');
SELECT * FROM pg_catalog.pg_input_error_info('{0,1,-2}                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.line');
--@ binary
SELECT NULL::line;
-- lseg
SELECT '[(0,0),(1,1)]'::lseg;
--@ binary
SELECT '[(0,0),(1,1)]'::lseg;
SELECT '[(0,0),(1,1)]'::lseg::text::lseg = '[(0,0),(1,1)]'::lseg;
SELECT pg_catalog.lseg_send('[(0,0),(1,1)]'::lseg);
SELECT '[(0,0),(0,0)]'::lseg;
--@ binary
SELECT '[(0,0),(0,0)]'::lseg;
SELECT '[(0,0),(0,0)]'::lseg::text::lseg = '[(0,0),(0,0)]'::lseg;
SELECT pg_catalog.lseg_send('[(0,0),(0,0)]'::lseg);
SELECT '[(1,2),(3,4)]'::lseg;
--@ binary
SELECT '[(1,2),(3,4)]'::lseg;
SELECT '[(1,2),(3,4)]'::lseg::text::lseg = '[(1,2),(3,4)]'::lseg;
SELECT pg_catalog.lseg_send('[(1,2),(3,4)]'::lseg);
SELECT '[(-1,5),(2,-3)]'::lseg;
--@ binary
SELECT '[(-1,5),(2,-3)]'::lseg;
SELECT '[(-1,5),(2,-3)]'::lseg::text::lseg = '[(-1,5),(2,-3)]'::lseg;
SELECT pg_catalog.lseg_send('[(-1,5),(2,-3)]'::lseg);
SELECT '[(0,0),(Infinity,1)]'::lseg;
--@ binary
SELECT '[(0,0),(Infinity,1)]'::lseg;
SELECT '[(0,0),(Infinity,1)]'::lseg::text::lseg = '[(0,0),(Infinity,1)]'::lseg;
SELECT pg_catalog.lseg_send('[(0,0),(Infinity,1)]'::lseg);
SELECT '[(NaN,0),(1,1)]'::lseg;
--@ binary
SELECT '[(NaN,0),(1,1)]'::lseg;
SELECT '[(NaN,0),(1,1)]'::lseg::text::lseg = '[(NaN,0),(1,1)]'::lseg;
SELECT pg_catalog.lseg_send('[(NaN,0),(1,1)]'::lseg);
SELECT ''::lseg;
SELECT ' '::lseg;
SELECT 'garbage'::lseg;
SELECT E'\x01'::lseg;
SELECT '[(0,0)]'::lseg;
SELECT '[(0,0),(1,1),(2,2)]'::lseg;
SELECT '(0,0),(1,1)'::lseg;
SELECT '[(0,0),(1,1)'::lseg;
SELECT '[(0,0)'::lseg;
SELECT '[(0,0),(1,1)] x'::lseg;
SELECT '[(0,0),(0,0)] x'::lseg;
SELECT '[(1,2)'::lseg;
SELECT '[(1,2),(3,4)] x'::lseg;
SELECT '[(-1,5)'::lseg;
SELECT '[(-1,5),(2,-3)] x'::lseg;
SELECT '[(0,0),(In'::lseg;
SELECT '[(0,0),(Infinity,1)] x'::lseg;
SELECT '[(NaN,0'::lseg;
SELECT '[(NaN,0),(1,1)] x'::lseg;
SELECT '[(0,0),(0,0)]                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::lseg;
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(1,1)]', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(0,0)]', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(1,2),(3,4)]', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(-1,5),(2,-3)]', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(Infinity,1)]', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(NaN,0),(1,1)]', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0)]', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(1,1),(2,2)]', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('(0,0),(1,1)', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(1,1)', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0)', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(1,1)] x', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(0,0)] x', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(1,2)', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(1,2),(3,4)] x', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(-1,5)', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(-1,5),(2,-3)] x', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(In', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(Infinity,1)] x', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(NaN,0', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(NaN,0),(1,1)] x', 'pg_catalog.lseg');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(0,0)]                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.lseg');
--@ binary
SELECT NULL::lseg;
-- path
SELECT '((0,0),(1,1),(2,0))'::path;
--@ binary
SELECT '((0,0),(1,1),(2,0))'::path;
SELECT '((0,0),(1,1),(2,0))'::path::text::path = '((0,0),(1,1),(2,0))'::path;
SELECT pg_catalog.path_send('((0,0),(1,1),(2,0))'::path);
SELECT '[(0,0),(1,1)]'::path;
--@ binary
SELECT '[(0,0),(1,1)]'::path;
SELECT '[(0,0),(1,1)]'::path::text::path = '[(0,0),(1,1)]'::path;
SELECT pg_catalog.path_send('[(0,0),(1,1)]'::path);
SELECT '((0,0))'::path;
--@ binary
SELECT '((0,0))'::path;
SELECT '((0,0))'::path::text::path = '((0,0))'::path;
SELECT pg_catalog.path_send('((0,0))'::path);
SELECT '[(0,0),(3,4),(6,0),(3,-4)]'::path;
--@ binary
SELECT '[(0,0),(3,4),(6,0),(3,-4)]'::path;
SELECT '[(0,0),(3,4),(6,0),(3,-4)]'::path::text::path = '[(0,0),(3,4),(6,0),(3,-4)]'::path;
SELECT pg_catalog.path_send('[(0,0),(3,4),(6,0),(3,-4)]'::path);
SELECT '((1,1),(2,2),(3,1))'::path;
--@ binary
SELECT '((1,1),(2,2),(3,1))'::path;
SELECT '((1,1),(2,2),(3,1))'::path::text::path = '((1,1),(2,2),(3,1))'::path;
SELECT pg_catalog.path_send('((1,1),(2,2),(3,1))'::path);
SELECT ''::path;
SELECT ' '::path;
SELECT 'garbage'::path;
SELECT E'\x01'::path;
SELECT '[(0,0),(1,1)'::path;
SELECT '((0,0),(1,1)]'::path;
SELECT '[]'::path;
SELECT '(0,0),(1,1)'::path;
SELECT '((0,0),(1'::path;
SELECT '((0,0),(1,1),(2,0)) x'::path;
SELECT '[(0,0)'::path;
SELECT '[(0,0),(1,1)] x'::path;
SELECT '((0'::path;
SELECT '((0,0)) x'::path;
SELECT '[(0,0),(3,4),'::path;
SELECT '[(0,0),(3,4),(6,0),(3,-4)] x'::path;
SELECT '((1,1),(2'::path;
SELECT '((1,1),(2,2),(3,1)) x'::path;
SELECT '[(0,0),(1,1)]                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::path;
SELECT * FROM pg_catalog.pg_input_error_info('((0,0),(1,1),(2,0))', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(1,1)]', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('((0,0))', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(3,4),(6,0),(3,-4)]', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('((1,1),(2,2),(3,1))', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(1,1)', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('((0,0),(1,1)]', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('[]', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('(0,0),(1,1)', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('((0,0),(1', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('((0,0),(1,1),(2,0)) x', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0)', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(1,1)] x', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('((0', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('((0,0)) x', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(3,4),', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(3,4),(6,0),(3,-4)] x', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('((1,1),(2', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('((1,1),(2,2),(3,1)) x', 'pg_catalog.path');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(1,1)]                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.path');
--@ binary
SELECT NULL::path;
-- point
SELECT '(0,0)'::point;
--@ binary
SELECT '(0,0)'::point;
SELECT '(0,0)'::point::text::point::text = '(0,0)'::point::text;
SELECT pg_catalog.point_send('(0,0)'::point);
SELECT '(1.5,-2.5)'::point;
--@ binary
SELECT '(1.5,-2.5)'::point;
SELECT '(1.5,-2.5)'::point::text::point::text = '(1.5,-2.5)'::point::text;
SELECT pg_catalog.point_send('(1.5,-2.5)'::point);
SELECT '(1e+300,-1e+300)'::point;
--@ binary
SELECT '(1e+300,-1e+300)'::point;
SELECT '(1e+300,-1e+300)'::point::text::point::text = '(1e+300,-1e+300)'::point::text;
SELECT pg_catalog.point_send('(1e+300,-1e+300)'::point);
SELECT '(NaN,NaN)'::point;
--@ binary
SELECT '(NaN,NaN)'::point;
SELECT '(NaN,NaN)'::point::text::point::text = '(NaN,NaN)'::point::text;
SELECT pg_catalog.point_send('(NaN,NaN)'::point);
SELECT '(Infinity,-Infinity)'::point;
--@ binary
SELECT '(Infinity,-Infinity)'::point;
SELECT '(Infinity,-Infinity)'::point::text::point::text = '(Infinity,-Infinity)'::point::text;
SELECT pg_catalog.point_send('(Infinity,-Infinity)'::point);
SELECT '(3,4)'::point;
--@ binary
SELECT '(3,4)'::point;
SELECT '(3,4)'::point::text::point::text = '(3,4)'::point::text;
SELECT pg_catalog.point_send('(3,4)'::point);
SELECT '(-0,0)'::point;
--@ binary
SELECT '(-0,0)'::point;
SELECT '(-0,0)'::point::text::point::text = '(-0,0)'::point::text;
SELECT pg_catalog.point_send('(-0,0)'::point);
SELECT ''::point;
SELECT ' '::point;
SELECT 'garbage'::point;
SELECT E'\x01'::point;
SELECT '(1,)'::point;
SELECT '1,2,3'::point;
SELECT '(1,2'::point;
SELECT '(1,2) x'::point;
SELECT '1,2'::point;
SELECT '(1e400,0)'::point;
SELECT '(1,2),(3,4)'::point;
SELECT '(0'::point;
SELECT '(0,0) x'::point;
SELECT '(1.5,'::point;
SELECT '(1.5,-2.5) x'::point;
SELECT '(1e+300,'::point;
SELECT '(1e+300,-1e+300) x'::point;
SELECT '(NaN'::point;
SELECT '(NaN,NaN) x'::point;
SELECT '(Infinity,'::point;
SELECT '(Infinity,-Infinity) x'::point;
SELECT '(3'::point;
SELECT '(3,4) x'::point;
SELECT '(-0'::point;
SELECT '(-0,0) x'::point;
SELECT '(1.5,-2.5)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::point;
SELECT * FROM pg_catalog.pg_input_error_info('(0,0)', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(1.5,-2.5)', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(1e+300,-1e+300)', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(NaN,NaN)', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(Infinity,-Infinity)', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(3,4)', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(-0,0)', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(1,)', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('1,2,3', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(1,2', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(1,2) x', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('1,2', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(1e400,0)', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(1,2),(3,4)', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(0', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(0,0) x', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(1.5,', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(1.5,-2.5) x', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(1e+300,', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(1e+300,-1e+300) x', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(NaN', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(NaN,NaN) x', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(Infinity,', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(Infinity,-Infinity) x', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(3', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(3,4) x', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(-0', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(-0,0) x', 'pg_catalog.point');
SELECT * FROM pg_catalog.pg_input_error_info('(1.5,-2.5)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.point');
--@ binary
SELECT NULL::point;
-- polygon
SELECT '((0,0),(1,1),(2,0))'::polygon;
--@ binary
SELECT '((0,0),(1,1),(2,0))'::polygon;
SELECT '((0,0),(1,1),(2,0))'::polygon::text::polygon::text = '((0,0),(1,1),(2,0))'::polygon::text;
SELECT pg_catalog.poly_send('((0,0),(1,1),(2,0))'::polygon);
SELECT '((0,0))'::polygon;
--@ binary
SELECT '((0,0))'::polygon;
SELECT '((0,0))'::polygon::text::polygon::text = '((0,0))'::polygon::text;
SELECT pg_catalog.poly_send('((0,0))'::polygon);
SELECT '((0,0),(0,1),(1,1),(1,0))'::polygon;
--@ binary
SELECT '((0,0),(0,1),(1,1),(1,0))'::polygon;
SELECT '((0,0),(0,1),(1,1),(1,0))'::polygon::text::polygon::text = '((0,0),(0,1),(1,1),(1,0))'::polygon::text;
SELECT pg_catalog.poly_send('((0,0),(0,1),(1,1),(1,0))'::polygon);
SELECT '((0,0),(2,2),(4,0),(2,-2))'::polygon;
--@ binary
SELECT '((0,0),(2,2),(4,0),(2,-2))'::polygon;
SELECT '((0,0),(2,2),(4,0),(2,-2))'::polygon::text::polygon::text = '((0,0),(2,2),(4,0),(2,-2))'::polygon::text;
SELECT pg_catalog.poly_send('((0,0),(2,2),(4,0),(2,-2))'::polygon);
SELECT '((1,1),(3,3),(5,1))'::polygon;
--@ binary
SELECT '((1,1),(3,3),(5,1))'::polygon;
SELECT '((1,1),(3,3),(5,1))'::polygon::text::polygon::text = '((1,1),(3,3),(5,1))'::polygon::text;
SELECT pg_catalog.poly_send('((1,1),(3,3),(5,1))'::polygon);
SELECT ''::polygon;
SELECT ' '::polygon;
SELECT 'garbage'::polygon;
SELECT E'\x01'::polygon;
SELECT '((0,0),(1,1)'::polygon;
SELECT '()'::polygon;
SELECT '[(0,0),(1,1)]'::polygon;
SELECT '0,0,1'::polygon;
SELECT '((0,0),(1'::polygon;
SELECT '((0,0),(1,1),(2,0)) x'::polygon;
SELECT '((0'::polygon;
SELECT '((0,0)) x'::polygon;
SELECT '((0,0),(0,1)'::polygon;
SELECT '((0,0),(0,1),(1,1),(1,0)) x'::polygon;
SELECT '((0,0),(2,2),'::polygon;
SELECT '((0,0),(2,2),(4,0),(2,-2)) x'::polygon;
SELECT '((1,1),(3'::polygon;
SELECT '((1,1),(3,3),(5,1)) x'::polygon;
SELECT '((0,0))                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y'::polygon;
SELECT * FROM pg_catalog.pg_input_error_info('((0,0),(1,1),(2,0))', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('((0,0))', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('((0,0),(0,1),(1,1),(1,0))', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('((0,0),(2,2),(4,0),(2,-2))', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('((1,1),(3,3),(5,1))', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info(' ', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('garbage', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info(E'\x01', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('((0,0),(1,1)', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('()', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('[(0,0),(1,1)]', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('0,0,1', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('((0,0),(1', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('((0,0),(1,1),(2,0)) x', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('((0', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('((0,0)) x', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('((0,0),(0,1)', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('((0,0),(0,1),(1,1),(1,0)) x', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('((0,0),(2,2),', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('((0,0),(2,2),(4,0),(2,-2)) x', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('((1,1),(3', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('((1,1),(3,3),(5,1)) x', 'pg_catalog.polygon');
SELECT * FROM pg_catalog.pg_input_error_info('((0,0))                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                y', 'pg_catalog.polygon');
--@ binary
SELECT NULL::polygon;

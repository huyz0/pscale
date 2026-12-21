-- Ported from PostgreSQL 17 src/test/regress/sql/int2.sql (PostgreSQL
-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then
-- each query statement, described; 0 left out that use a psql
-- variable (0) or fail in Postgres only for an object of the suite
-- not ported.
CREATE TABLE CHAR_TBL(f1 char(4));
CREATE TABLE FLOAT8_TBL(f1 float8);
CREATE TABLE INT2_TBL(f1 int2);
CREATE TABLE INT4_TBL(f1 int4);
CREATE TABLE INT8_TBL(q1 int8, q2 int8);
CREATE TABLE TEXT_TBL (f1 text);
CREATE TABLE VARCHAR_TBL(f1 varchar(4));
--# describe
INSERT INTO INT2_TBL(f1) VALUES ('34.5')
--# describe
INSERT INTO INT2_TBL(f1) VALUES ('100000')
--# describe
INSERT INTO INT2_TBL(f1) VALUES ('asdf')
--# describe
INSERT INTO INT2_TBL(f1) VALUES ('    ')
--# describe
INSERT INTO INT2_TBL(f1) VALUES ('- 1234')
--# describe
INSERT INTO INT2_TBL(f1) VALUES ('4 444')
--# describe
INSERT INTO INT2_TBL(f1) VALUES ('123 dt')
--# describe
INSERT INTO INT2_TBL(f1) VALUES ('')
--# describe
SELECT * FROM INT2_TBL
--# describe
SELECT pg_input_is_valid('34', 'int2')
--# describe
SELECT pg_input_is_valid('asdf', 'int2')
--# describe
SELECT pg_input_is_valid('50000', 'int2')
--# describe
SELECT * FROM pg_input_error_info('50000', 'int2')
--# describe
SELECT pg_input_is_valid(' 1 3  5 ', 'int2vector')
--# describe
SELECT * FROM pg_input_error_info('1 asdf', 'int2vector')
--# describe
SELECT * FROM pg_input_error_info('50000', 'int2vector')
--# describe
SELECT * FROM INT2_TBL AS f(a, b)
--# describe
SELECT * FROM (TABLE int2_tbl) AS s (a, b)
--# describe
SELECT i.* FROM INT2_TBL i WHERE i.f1 <> int2 '0'
--# describe
SELECT i.* FROM INT2_TBL i WHERE i.f1 <> int4 '0'
--# describe
SELECT i.* FROM INT2_TBL i WHERE i.f1 = int2 '0'
--# describe
SELECT i.* FROM INT2_TBL i WHERE i.f1 = int4 '0'
--# describe
SELECT i.* FROM INT2_TBL i WHERE i.f1 < int2 '0'
--# describe
SELECT i.* FROM INT2_TBL i WHERE i.f1 < int4 '0'
--# describe
SELECT i.* FROM INT2_TBL i WHERE i.f1 <= int2 '0'
--# describe
SELECT i.* FROM INT2_TBL i WHERE i.f1 <= int4 '0'
--# describe
SELECT i.* FROM INT2_TBL i WHERE i.f1 > int2 '0'
--# describe
SELECT i.* FROM INT2_TBL i WHERE i.f1 > int4 '0'
--# describe
SELECT i.* FROM INT2_TBL i WHERE i.f1 >= int2 '0'
--# describe
SELECT i.* FROM INT2_TBL i WHERE i.f1 >= int4 '0'
--# describe
SELECT i.* FROM INT2_TBL i WHERE (i.f1 % int2 '2') = int2 '1'
--# describe
SELECT i.* FROM INT2_TBL i WHERE (i.f1 % int4 '2') = int2 '0'
--# describe
SELECT i.f1, i.f1 * int2 '2' AS x FROM INT2_TBL i
--# describe
SELECT i.f1, i.f1 * int2 '2' AS x FROM INT2_TBL i
WHERE abs(f1) < 16384
--# describe
SELECT i.f1, i.f1 * int4 '2' AS x FROM INT2_TBL i
--# describe
SELECT i.f1, i.f1 + int2 '2' AS x FROM INT2_TBL i
--# describe
SELECT i.f1, i.f1 + int2 '2' AS x FROM INT2_TBL i
WHERE f1 < 32766
--# describe
SELECT i.f1, i.f1 + int4 '2' AS x FROM INT2_TBL i
--# describe
SELECT i.f1, i.f1 - int2 '2' AS x FROM INT2_TBL i
--# describe
SELECT i.f1, i.f1 - int2 '2' AS x FROM INT2_TBL i
WHERE f1 > -32767
--# describe
SELECT i.f1, i.f1 - int4 '2' AS x FROM INT2_TBL i
--# describe
SELECT i.f1, i.f1 / int2 '2' AS x FROM INT2_TBL i
--# describe
SELECT i.f1, i.f1 / int4 '2' AS x FROM INT2_TBL i
--# describe
SELECT (-1::int2<<15)::text
--# describe
SELECT ((-1::int2<<15)+1::int2)::text
--# describe
SELECT (-32768)::int2 * (-1)::int2
--# describe
SELECT (-32768)::int2 / (-1)::int2
--# describe
SELECT (-32768)::int2 % (-1)::int2
--# describe
SELECT x, x::int2 AS int2_value
FROM (VALUES (-2.5::float8),
             (-1.5::float8),
             (-0.5::float8),
             (0.0::float8),
             (0.5::float8),
             (1.5::float8),
             (2.5::float8)) t(x)
--# describe
SELECT x, x::int2 AS int2_value
FROM (VALUES (-2.5::numeric),
             (-1.5::numeric),
             (-0.5::numeric),
             (0.0::numeric),
             (0.5::numeric),
             (1.5::numeric),
             (2.5::numeric)) t(x)
--# describe
SELECT int2 '0b100101'
--# describe
SELECT int2 '0o273'
--# describe
SELECT int2 '0x42F'
--# describe
SELECT int2 '0b'
--# describe
SELECT int2 '0o'
--# describe
SELECT int2 '0x'
--# describe
SELECT int2 '0b111111111111111'
--# describe
SELECT int2 '0b1000000000000000'
--# describe
SELECT int2 '0o77777'
--# describe
SELECT int2 '0o100000'
--# describe
SELECT int2 '0x7FFF'
--# describe
SELECT int2 '0x8000'
--# describe
SELECT int2 '-0b1000000000000000'
--# describe
SELECT int2 '-0b1000000000000001'
--# describe
SELECT int2 '-0o100000'
--# describe
SELECT int2 '-0o100001'
--# describe
SELECT int2 '-0x8000'
--# describe
SELECT int2 '-0x8001'
--# describe
SELECT int2 '1_000'
--# describe
SELECT int2 '1_2_3'
--# describe
SELECT int2 '0xE_FF'
--# describe
SELECT int2 '0o2_73'
--# describe
SELECT int2 '0b_10_0101'
--# describe
SELECT int2 '_100'
--# describe
SELECT int2 '100_'
--# describe
SELECT int2 '10__000'

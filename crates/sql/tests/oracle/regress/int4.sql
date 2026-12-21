-- Ported from PostgreSQL 17 src/test/regress/sql/int4.sql (PostgreSQL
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
INSERT INTO INT4_TBL(f1) VALUES ('34.5')
--# describe
INSERT INTO INT4_TBL(f1) VALUES ('1000000000000')
--# describe
INSERT INTO INT4_TBL(f1) VALUES ('asdf')
--# describe
INSERT INTO INT4_TBL(f1) VALUES ('     ')
--# describe
INSERT INTO INT4_TBL(f1) VALUES ('   asdf   ')
--# describe
INSERT INTO INT4_TBL(f1) VALUES ('- 1234')
--# describe
INSERT INTO INT4_TBL(f1) VALUES ('123       5')
--# describe
INSERT INTO INT4_TBL(f1) VALUES ('')
--# describe
SELECT * FROM INT4_TBL
--# describe
SELECT pg_input_is_valid('34', 'int4')
--# describe
SELECT pg_input_is_valid('asdf', 'int4')
--# describe
SELECT pg_input_is_valid('1000000000000', 'int4')
--# describe
SELECT * FROM pg_input_error_info('1000000000000', 'int4')
--# describe
SELECT i.* FROM INT4_TBL i WHERE i.f1 <> int2 '0'
--# describe
SELECT i.* FROM INT4_TBL i WHERE i.f1 <> int4 '0'
--# describe
SELECT i.* FROM INT4_TBL i WHERE i.f1 = int2 '0'
--# describe
SELECT i.* FROM INT4_TBL i WHERE i.f1 = int4 '0'
--# describe
SELECT i.* FROM INT4_TBL i WHERE i.f1 < int2 '0'
--# describe
SELECT i.* FROM INT4_TBL i WHERE i.f1 < int4 '0'
--# describe
SELECT i.* FROM INT4_TBL i WHERE i.f1 <= int2 '0'
--# describe
SELECT i.* FROM INT4_TBL i WHERE i.f1 <= int4 '0'
--# describe
SELECT i.* FROM INT4_TBL i WHERE i.f1 > int2 '0'
--# describe
SELECT i.* FROM INT4_TBL i WHERE i.f1 > int4 '0'
--# describe
SELECT i.* FROM INT4_TBL i WHERE i.f1 >= int2 '0'
--# describe
SELECT i.* FROM INT4_TBL i WHERE i.f1 >= int4 '0'
--# describe
SELECT i.* FROM INT4_TBL i WHERE (i.f1 % int2 '2') = int2 '1'
--# describe
SELECT i.* FROM INT4_TBL i WHERE (i.f1 % int4 '2') = int2 '0'
--# describe
SELECT i.f1, i.f1 * int2 '2' AS x FROM INT4_TBL i
--# describe
SELECT i.f1, i.f1 * int2 '2' AS x FROM INT4_TBL i
WHERE abs(f1) < 1073741824
--# describe
SELECT i.f1, i.f1 * int4 '2' AS x FROM INT4_TBL i
--# describe
SELECT i.f1, i.f1 * int4 '2' AS x FROM INT4_TBL i
WHERE abs(f1) < 1073741824
--# describe
SELECT i.f1, i.f1 + int2 '2' AS x FROM INT4_TBL i
--# describe
SELECT i.f1, i.f1 + int2 '2' AS x FROM INT4_TBL i
WHERE f1 < 2147483646
--# describe
SELECT i.f1, i.f1 + int4 '2' AS x FROM INT4_TBL i
--# describe
SELECT i.f1, i.f1 + int4 '2' AS x FROM INT4_TBL i
WHERE f1 < 2147483646
--# describe
SELECT i.f1, i.f1 - int2 '2' AS x FROM INT4_TBL i
--# describe
SELECT i.f1, i.f1 - int2 '2' AS x FROM INT4_TBL i
WHERE f1 > -2147483647
--# describe
SELECT i.f1, i.f1 - int4 '2' AS x FROM INT4_TBL i
--# describe
SELECT i.f1, i.f1 - int4 '2' AS x FROM INT4_TBL i
WHERE f1 > -2147483647
--# describe
SELECT i.f1, i.f1 / int2 '2' AS x FROM INT4_TBL i
--# describe
SELECT i.f1, i.f1 / int4 '2' AS x FROM INT4_TBL i
--# describe
SELECT -2+3 AS one
--# describe
SELECT 4-2 AS two
--# describe
SELECT 2- -1 AS three
--# describe
SELECT 2 - -2 AS four
--# describe
SELECT int2 '2' * int2 '2' = int2 '16' / int2 '4' AS true
--# describe
SELECT int4 '2' * int2 '2' = int2 '16' / int4 '4' AS true
--# describe
SELECT int2 '2' * int4 '2' = int4 '16' / int2 '4' AS true
--# describe
SELECT int4 '1000' < int4 '999' AS false
--# describe
SELECT 1 + 1 + 1 + 1 + 1 + 1 + 1 + 1 + 1 + 1 AS ten
--# describe
SELECT 2 + 2 / 2 AS three
--# describe
SELECT (2 + 2) / 2 AS two
--# describe
SELECT (-1::int4<<31)::text
--# describe
SELECT ((-1::int4<<31)+1)::text
--# describe
SELECT (-2147483648)::int4 * (-1)::int4
--# describe
SELECT (-2147483648)::int4 / (-1)::int4
--# describe
SELECT (-2147483648)::int4 % (-1)::int4
--# describe
SELECT (-2147483648)::int4 * (-1)::int2
--# describe
SELECT (-2147483648)::int4 / (-1)::int2
--# describe
SELECT (-2147483648)::int4 % (-1)::int2
--# describe
SELECT to_char(2, '9V999999999')
--# describe
SELECT to_char(3, '9V999999999')
--# describe
SELECT to_char(214748364, '999999999V9')
--# describe
SELECT to_char(2147483647, '9V9')
--# describe
SELECT to_char(-2, '9V999999999')
--# describe
SELECT to_char((-2147483648)::int4, '9V9')
--# describe
SELECT to_char(1, '9V9999999999')
--# describe
SELECT x, x::int4 AS int4_value
FROM (VALUES (-2.5::float8),
             (-1.5::float8),
             (-0.5::float8),
             (0.0::float8),
             (0.5::float8),
             (1.5::float8),
             (2.5::float8)) t(x)
--# describe
SELECT x, x::int4 AS int4_value
FROM (VALUES (-2.5::numeric),
             (-1.5::numeric),
             (-0.5::numeric),
             (0.0::numeric),
             (0.5::numeric),
             (1.5::numeric),
             (2.5::numeric)) t(x)
--# describe
SELECT a, b, gcd(a, b), gcd(a, -b), gcd(b, a), gcd(-b, a)
FROM (VALUES (0::int4, 0::int4),
             (0::int4, 6410818::int4),
             (61866666::int4, 6410818::int4),
             (-61866666::int4, 6410818::int4),
             ((-2147483648)::int4, 1::int4),
             ((-2147483648)::int4, 2147483647::int4),
             ((-2147483648)::int4, 1073741824::int4)) AS v(a, b)
--# describe
SELECT gcd((-2147483648)::int4, 0::int4)
--# describe
SELECT gcd((-2147483648)::int4, (-2147483648)::int4)
--# describe
SELECT a, b, lcm(a, b), lcm(a, -b), lcm(b, a), lcm(-b, a)
FROM (VALUES (0::int4, 0::int4),
             (0::int4, 42::int4),
             (42::int4, 42::int4),
             (330::int4, 462::int4),
             (-330::int4, 462::int4),
             ((-2147483648)::int4, 0::int4)) AS v(a, b)
--# describe
SELECT lcm((-2147483648)::int4, 1::int4)
--# describe
SELECT lcm(2147483647::int4, 2147483646::int4)
--# describe
SELECT int4 '0b100101'
--# describe
SELECT int4 '0o273'
--# describe
SELECT int4 '0x42F'
--# describe
SELECT int4 '0b'
--# describe
SELECT int4 '0o'
--# describe
SELECT int4 '0x'
--# describe
SELECT int4 '0b1111111111111111111111111111111'
--# describe
SELECT int4 '0b10000000000000000000000000000000'
--# describe
SELECT int4 '0o17777777777'
--# describe
SELECT int4 '0o20000000000'
--# describe
SELECT int4 '0x7FFFFFFF'
--# describe
SELECT int4 '0x80000000'
--# describe
SELECT int4 '-0b10000000000000000000000000000000'
--# describe
SELECT int4 '-0b10000000000000000000000000000001'
--# describe
SELECT int4 '-0o20000000000'
--# describe
SELECT int4 '-0o20000000001'
--# describe
SELECT int4 '-0x80000000'
--# describe
SELECT int4 '-0x80000001'
--# describe
SELECT int4 '1_000_000'
--# describe
SELECT int4 '1_2_3'
--# describe
SELECT int4 '0x1EEE_FFFF'
--# describe
SELECT int4 '0o2_73'
--# describe
SELECT int4 '0b_10_0101'
--# describe
SELECT int4 '_100'
--# describe
SELECT int4 '100_'
--# describe
SELECT int4 '100__000'

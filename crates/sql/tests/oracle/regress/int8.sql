-- Ported from PostgreSQL 17 src/test/regress/sql/int8.sql (PostgreSQL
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
INSERT INTO INT8_TBL(q1) VALUES ('      ')
--# describe
INSERT INTO INT8_TBL(q1) VALUES ('xxx')
--# describe
INSERT INTO INT8_TBL(q1) VALUES ('3908203590239580293850293850329485')
--# describe
INSERT INTO INT8_TBL(q1) VALUES ('-1204982019841029840928340329840934')
--# describe
INSERT INTO INT8_TBL(q1) VALUES ('- 123')
--# describe
INSERT INTO INT8_TBL(q1) VALUES ('  345     5')
--# describe
INSERT INTO INT8_TBL(q1) VALUES ('')
--# describe
SELECT * FROM INT8_TBL
--# describe
SELECT pg_input_is_valid('34', 'int8')
--# describe
SELECT pg_input_is_valid('asdf', 'int8')
--# describe
SELECT pg_input_is_valid('10000000000000000000', 'int8')
--# describe
SELECT * FROM pg_input_error_info('10000000000000000000', 'int8')
--# describe
SELECT * FROM INT8_TBL WHERE q2 = 4567890123456789
--# describe
SELECT * FROM INT8_TBL WHERE q2 <> 4567890123456789
--# describe
SELECT * FROM INT8_TBL WHERE q2 < 4567890123456789
--# describe
SELECT * FROM INT8_TBL WHERE q2 > 4567890123456789
--# describe
SELECT * FROM INT8_TBL WHERE q2 <= 4567890123456789
--# describe
SELECT * FROM INT8_TBL WHERE q2 >= 4567890123456789
--# describe
SELECT * FROM INT8_TBL WHERE q2 = 456
--# describe
SELECT * FROM INT8_TBL WHERE q2 <> 456
--# describe
SELECT * FROM INT8_TBL WHERE q2 < 456
--# describe
SELECT * FROM INT8_TBL WHERE q2 > 456
--# describe
SELECT * FROM INT8_TBL WHERE q2 <= 456
--# describe
SELECT * FROM INT8_TBL WHERE q2 >= 456
--# describe
SELECT * FROM INT8_TBL WHERE 123 = q1
--# describe
SELECT * FROM INT8_TBL WHERE 123 <> q1
--# describe
SELECT * FROM INT8_TBL WHERE 123 < q1
--# describe
SELECT * FROM INT8_TBL WHERE 123 > q1
--# describe
SELECT * FROM INT8_TBL WHERE 123 <= q1
--# describe
SELECT * FROM INT8_TBL WHERE 123 >= q1
--# describe
SELECT * FROM INT8_TBL WHERE q2 = '456'::int2
--# describe
SELECT * FROM INT8_TBL WHERE q2 <> '456'::int2
--# describe
SELECT * FROM INT8_TBL WHERE q2 < '456'::int2
--# describe
SELECT * FROM INT8_TBL WHERE q2 > '456'::int2
--# describe
SELECT * FROM INT8_TBL WHERE q2 <= '456'::int2
--# describe
SELECT * FROM INT8_TBL WHERE q2 >= '456'::int2
--# describe
SELECT * FROM INT8_TBL WHERE '123'::int2 = q1
--# describe
SELECT * FROM INT8_TBL WHERE '123'::int2 <> q1
--# describe
SELECT * FROM INT8_TBL WHERE '123'::int2 < q1
--# describe
SELECT * FROM INT8_TBL WHERE '123'::int2 > q1
--# describe
SELECT * FROM INT8_TBL WHERE '123'::int2 <= q1
--# describe
SELECT * FROM INT8_TBL WHERE '123'::int2 >= q1
--# describe
SELECT q1 AS plus, -q1 AS minus FROM INT8_TBL
--# describe
SELECT q1, q2, q1 + q2 AS plus FROM INT8_TBL
--# describe
SELECT q1, q2, q1 - q2 AS minus FROM INT8_TBL
--# describe
SELECT q1, q2, q1 * q2 AS multiply FROM INT8_TBL
--# describe
SELECT q1, q2, q1 * q2 AS multiply FROM INT8_TBL
 WHERE q1 < 1000 or (q2 > 0 and q2 < 1000)
--# describe
SELECT q1, q2, q1 / q2 AS divide, q1 % q2 AS mod FROM INT8_TBL
--# describe
SELECT q1, float8(q1) FROM INT8_TBL
--# describe
SELECT q2, float8(q2) FROM INT8_TBL
--# describe
SELECT 37 + q1 AS plus4 FROM INT8_TBL
--# describe
SELECT 37 - q1 AS minus4 FROM INT8_TBL
--# describe
SELECT 2 * q1 AS "twice int4" FROM INT8_TBL
--# describe
SELECT q1 * 2 AS "twice int4" FROM INT8_TBL
--# describe
SELECT q1 + 42::int4 AS "8plus4", q1 - 42::int4 AS "8minus4", q1 * 42::int4 AS "8mul4", q1 / 42::int4 AS "8div4" FROM INT8_TBL
--# describe
SELECT 246::int4 + q1 AS "4plus8", 246::int4 - q1 AS "4minus8", 246::int4 * q1 AS "4mul8", 246::int4 / q1 AS "4div8" FROM INT8_TBL
--# describe
SELECT q1 + 42::int2 AS "8plus2", q1 - 42::int2 AS "8minus2", q1 * 42::int2 AS "8mul2", q1 / 42::int2 AS "8div2" FROM INT8_TBL
--# describe
SELECT 246::int2 + q1 AS "2plus8", 246::int2 - q1 AS "2minus8", 246::int2 * q1 AS "2mul8", 246::int2 / q1 AS "2div8" FROM INT8_TBL
--# describe
SELECT q2, abs(q2) FROM INT8_TBL
--# describe
SELECT min(q1), min(q2) FROM INT8_TBL
--# describe
SELECT max(q1), max(q2) FROM INT8_TBL
--# describe
SELECT to_char(q1, '9G999G999G999G999G999'), to_char(q2, '9,999,999,999,999,999')
	FROM INT8_TBL
--# describe
SELECT to_char(q1, '9G999G999G999G999G999D999G999'), to_char(q2, '9,999,999,999,999,999.999,999')
	FROM INT8_TBL
--# describe
SELECT to_char( (q1 * -1), '9999999999999999PR'), to_char( (q2 * -1), '9999999999999999.999PR')
	FROM INT8_TBL
--# describe
SELECT to_char( (q1 * -1), '9999999999999999S'), to_char( (q2 * -1), 'S9999999999999999')
	FROM INT8_TBL
--# describe
SELECT to_char(q2, 'MI9999999999999999')     FROM INT8_TBL
--# describe
SELECT to_char(q2, 'FMS9999999999999999')    FROM INT8_TBL
--# describe
SELECT to_char(q2, 'FM9999999999999999THPR') FROM INT8_TBL
--# describe
SELECT to_char(q2, 'SG9999999999999999th')   FROM INT8_TBL
--# describe
SELECT to_char(q2, '0999999999999999')       FROM INT8_TBL
--# describe
SELECT to_char(q2, 'S0999999999999999')      FROM INT8_TBL
--# describe
SELECT to_char(q2, 'FM0999999999999999')     FROM INT8_TBL
--# describe
SELECT to_char(q2, 'FM9999999999999999.000') FROM INT8_TBL
--# describe
SELECT to_char(q2, 'L9999999999999999.000')  FROM INT8_TBL
--# describe
SELECT to_char(q2, 'FM9999999999999999.999') FROM INT8_TBL
--# describe
SELECT to_char(q2, 'S 9 9 9 9 9 9 9 9 9 9 9 9 9 9 9 9 . 9 9 9') FROM INT8_TBL
--# describe
SELECT to_char(q2, E'99999 "text" 9999 "9999" 999 "\\"text between quote marks\\"" 9999') FROM INT8_TBL
--# describe
SELECT to_char(q2, '999999SG9999999999')     FROM INT8_TBL
--# describe
select '-9223372036854775808'::int8
--# describe
select '-9223372036854775809'::int8
--# describe
select '9223372036854775807'::int8
--# describe
select '9223372036854775808'::int8
--# describe
select -('-9223372036854775807'::int8)
--# describe
select -('-9223372036854775808'::int8)
--# describe
select 0::int8 - '-9223372036854775808'::int8
--# describe
select '9223372036854775800'::int8 + '9223372036854775800'::int8
--# describe
select '-9223372036854775800'::int8 + '-9223372036854775800'::int8
--# describe
select '9223372036854775800'::int8 - '-9223372036854775800'::int8
--# describe
select '-9223372036854775800'::int8 - '9223372036854775800'::int8
--# describe
select '9223372036854775800'::int8 * '9223372036854775800'::int8
--# describe
select '9223372036854775800'::int8 / '0'::int8
--# describe
select '9223372036854775800'::int8 % '0'::int8
--# describe
select abs('-9223372036854775808'::int8)
--# describe
select '9223372036854775800'::int8 + '100'::int4
--# describe
select '-9223372036854775800'::int8 - '100'::int4
--# describe
select '9223372036854775800'::int8 * '100'::int4
--# describe
select '100'::int4 + '9223372036854775800'::int8
--# describe
select '-100'::int4 - '9223372036854775800'::int8
--# describe
select '100'::int4 * '9223372036854775800'::int8
--# describe
select '9223372036854775800'::int8 + '100'::int2
--# describe
select '-9223372036854775800'::int8 - '100'::int2
--# describe
select '9223372036854775800'::int8 * '100'::int2
--# describe
select '-9223372036854775808'::int8 / '0'::int2
--# describe
select '100'::int2 + '9223372036854775800'::int8
--# describe
select '-100'::int2 - '9223372036854775800'::int8
--# describe
select '100'::int2 * '9223372036854775800'::int8
--# describe
select '100'::int2 / '0'::int8
--# describe
SELECT CAST(q1 AS int4) FROM int8_tbl WHERE q2 = 456
--# describe
SELECT CAST(q1 AS int4) FROM int8_tbl WHERE q2 <> 456
--# describe
SELECT CAST(q1 AS int2) FROM int8_tbl WHERE q2 = 456
--# describe
SELECT CAST(q1 AS int2) FROM int8_tbl WHERE q2 <> 456
--# describe
SELECT CAST('42'::int2 AS int8), CAST('-37'::int2 AS int8)
--# describe
SELECT CAST(q1 AS float4), CAST(q2 AS float8) FROM INT8_TBL
--# describe
SELECT CAST('36854775807.0'::float4 AS int8)
--# describe
SELECT CAST('922337203685477580700.0'::float8 AS int8)
--# describe
SELECT CAST(q1 AS oid) FROM INT8_TBL
--# describe
SELECT oid::int8 FROM pg_class WHERE relname = 'pg_class'
--# describe
SELECT q1, q2, q1 & q2 AS "and", q1 | q2 AS "or", q1 # q2 AS "xor", ~q1 AS "not" FROM INT8_TBL
--# describe
SELECT q1, q1 << 2 AS "shl", q1 >> 3 AS "shr" FROM INT8_TBL
--# describe
SELECT * FROM generate_series('+4567890123456789'::int8, '+4567890123456799'::int8)
--# describe
SELECT * FROM generate_series('+4567890123456789'::int8, '+4567890123456799'::int8, 0)
--# describe
SELECT * FROM generate_series('+4567890123456789'::int8, '+4567890123456799'::int8, 2)
--# describe
SELECT (-1::int8<<63)::text
--# describe
SELECT ((-1::int8<<63)+1)::text
--# describe
SELECT (-9223372036854775808)::int8 * (-1)::int8
--# describe
SELECT (-9223372036854775808)::int8 / (-1)::int8
--# describe
SELECT (-9223372036854775808)::int8 % (-1)::int8
--# describe
SELECT (-9223372036854775808)::int8 * (-1)::int4
--# describe
SELECT (-9223372036854775808)::int8 / (-1)::int4
--# describe
SELECT (-9223372036854775808)::int8 % (-1)::int4
--# describe
SELECT (-9223372036854775808)::int8 * (-1)::int2
--# describe
SELECT (-9223372036854775808)::int8 / (-1)::int2
--# describe
SELECT (-9223372036854775808)::int8 % (-1)::int2
--# describe
SELECT x, x::int8 AS int8_value
FROM (VALUES (-2.5::float8),
             (-1.5::float8),
             (-0.5::float8),
             (0.0::float8),
             (0.5::float8),
             (1.5::float8),
             (2.5::float8)) t(x)
--# describe
SELECT x, x::int8 AS int8_value
FROM (VALUES (-2.5::numeric),
             (-1.5::numeric),
             (-0.5::numeric),
             (0.0::numeric),
             (0.5::numeric),
             (1.5::numeric),
             (2.5::numeric)) t(x)
--# describe
SELECT a, b, gcd(a, b), gcd(a, -b), gcd(b, a), gcd(-b, a)
FROM (VALUES (0::int8, 0::int8),
             (0::int8, 29893644334::int8),
             (288484263558::int8, 29893644334::int8),
             (-288484263558::int8, 29893644334::int8),
             ((-9223372036854775808)::int8, 1::int8),
             ((-9223372036854775808)::int8, 9223372036854775807::int8),
             ((-9223372036854775808)::int8, 4611686018427387904::int8)) AS v(a, b)
--# describe
SELECT gcd((-9223372036854775808)::int8, 0::int8)
--# describe
SELECT gcd((-9223372036854775808)::int8, (-9223372036854775808)::int8)
--# describe
SELECT a, b, lcm(a, b), lcm(a, -b), lcm(b, a), lcm(-b, a)
FROM (VALUES (0::int8, 0::int8),
             (0::int8, 29893644334::int8),
             (29893644334::int8, 29893644334::int8),
             (288484263558::int8, 29893644334::int8),
             (-288484263558::int8, 29893644334::int8),
             ((-9223372036854775808)::int8, 0::int8)) AS v(a, b)
--# describe
SELECT lcm((-9223372036854775808)::int8, 1::int8)
--# describe
SELECT lcm(9223372036854775807::int8, 9223372036854775806::int8)
--# describe
SELECT int8 '0b100101'
--# describe
SELECT int8 '0o273'
--# describe
SELECT int8 '0x42F'
--# describe
SELECT int8 '0b'
--# describe
SELECT int8 '0o'
--# describe
SELECT int8 '0x'
--# describe
SELECT int8 '0b111111111111111111111111111111111111111111111111111111111111111'
--# describe
SELECT int8 '0b1000000000000000000000000000000000000000000000000000000000000000'
--# describe
SELECT int8 '0o777777777777777777777'
--# describe
SELECT int8 '0o1000000000000000000000'
--# describe
SELECT int8 '0x7FFFFFFFFFFFFFFF'
--# describe
SELECT int8 '0x8000000000000000'
--# describe
SELECT int8 '-0b1000000000000000000000000000000000000000000000000000000000000000'
--# describe
SELECT int8 '-0b1000000000000000000000000000000000000000000000000000000000000001'
--# describe
SELECT int8 '-0o1000000000000000000000'
--# describe
SELECT int8 '-0o1000000000000000000001'
--# describe
SELECT int8 '-0x8000000000000000'
--# describe
SELECT int8 '-0x8000000000000001'
--# describe
SELECT int8 '1_000_000'
--# describe
SELECT int8 '1_2_3'
--# describe
SELECT int8 '0x1EEE_FFFF'
--# describe
SELECT int8 '0o2_73'
--# describe
SELECT int8 '0b_10_0101'
--# describe
SELECT int8 '_100'
--# describe
SELECT int8 '100_'
--# describe
SELECT int8 '100__000'

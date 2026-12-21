-- Ported from PostgreSQL 17 src/test/regress/sql/numerology.sql (PostgreSQL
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
CREATE TABLE TEMP_FLOAT (f1 FLOAT8);
CREATE TABLE TEMP_INT4 (f1 INT4);
CREATE TABLE TEMP_INT2 (f1 INT2);
CREATE TABLE TEMP_GROUP (f1 INT4, f2 INT4, f3 FLOAT8);
--# describe
SELECT 0b100101
--# describe
SELECT 0o273
--# describe
SELECT 0x42F
--# describe
SELECT 0b1111111111111111111111111111111
--# describe
SELECT 0b10000000000000000000000000000000
--# describe
SELECT 0o17777777777
--# describe
SELECT 0o20000000000
--# describe
SELECT 0x7FFFFFFF
--# describe
SELECT 0x80000000
--# describe
SELECT -0b10000000000000000000000000000000
--# describe
SELECT -0b10000000000000000000000000000001
--# describe
SELECT -0o20000000000
--# describe
SELECT -0o20000000001
--# describe
SELECT -0x80000000
--# describe
SELECT -0x80000001
--# describe
SELECT 0b111111111111111111111111111111111111111111111111111111111111111
--# describe
SELECT 0b1000000000000000000000000000000000000000000000000000000000000000
--# describe
SELECT 0o777777777777777777777
--# describe
SELECT 0o1000000000000000000000
--# describe
SELECT 0x7FFFFFFFFFFFFFFF
--# describe
SELECT 0x8000000000000000
--# describe
SELECT -0b1000000000000000000000000000000000000000000000000000000000000000
--# describe
SELECT -0b1000000000000000000000000000000000000000000000000000000000000001
--# describe
SELECT -0o1000000000000000000000
--# describe
SELECT -0o1000000000000000000001
--# describe
SELECT -0x8000000000000000
--# describe
SELECT -0x8000000000000001
--# describe
SELECT 123abc
--# describe
SELECT 0x0o
--# describe
SELECT 0.a
--# describe
SELECT 0.0a
--# describe
SELECT .0a
--# describe
SELECT 0.0e1a
--# describe
SELECT 0.0e
--# describe
SELECT 0.0e+a
--# describe
SELECT 0b
--# describe
SELECT 1b
--# describe
SELECT 0b0x
--# describe
SELECT 0o
--# describe
SELECT 1o
--# describe
SELECT 0o0x
--# describe
SELECT 0x
--# describe
SELECT 1x
--# describe
SELECT 0x0y
--# describe
SELECT 1_000_000
--# describe
SELECT 1_2_3
--# describe
SELECT 0x1EEE_FFFF
--# describe
SELECT 0o2_73
--# describe
SELECT 0b_10_0101
--# describe
SELECT 1_000.000_005
--# describe
SELECT 1_000.
--# describe
SELECT .000_005
--# describe
SELECT 1_000.5e0_1
--# describe
SELECT _100
--# describe
SELECT 100_
--# describe
SELECT 100__000
--# describe
SELECT _1_000.5
--# describe
SELECT 1_000_.5
--# describe
SELECT 1_000._5
--# describe
SELECT 1_000.5_
--# describe
SELECT 1_000.5e_1
--# describe
INSERT INTO TEMP_FLOAT (f1)
  SELECT float8(f1) FROM INT4_TBL
--# describe
INSERT INTO TEMP_FLOAT (f1)
  SELECT float8(f1) FROM INT2_TBL
--# describe
SELECT f1 FROM TEMP_FLOAT
  ORDER BY f1
--# describe
INSERT INTO TEMP_INT4 (f1)
  SELECT int4(f1) FROM FLOAT8_TBL
  WHERE (f1 > -2147483647) AND (f1 < 2147483647)
--# describe
INSERT INTO TEMP_INT4 (f1)
  SELECT int4(f1) FROM INT2_TBL
--# describe
SELECT f1 FROM TEMP_INT4
  ORDER BY f1
--# describe
INSERT INTO TEMP_INT2 (f1)
  SELECT int2(f1) FROM FLOAT8_TBL
  WHERE (f1 >= -32767) AND (f1 <= 32767)
--# describe
INSERT INTO TEMP_INT2 (f1)
  SELECT int2(f1) FROM INT4_TBL
  WHERE (f1 >= -32767) AND (f1 <= 32767)
--# describe
SELECT f1 FROM TEMP_INT2
  ORDER BY f1
--# describe
INSERT INTO TEMP_GROUP
  SELECT 1, (- i.f1), (- f.f1)
  FROM INT4_TBL i, FLOAT8_TBL f
--# describe
INSERT INTO TEMP_GROUP
  SELECT 2, i.f1, f.f1
  FROM INT4_TBL i, FLOAT8_TBL f
--# describe
SELECT DISTINCT f1 AS two FROM TEMP_GROUP ORDER BY 1
--# describe
SELECT f1 AS two, max(f3) AS max_float, min(f3) as min_float
  FROM TEMP_GROUP
  GROUP BY f1
  ORDER BY two, max_float, min_float
--# describe
SELECT f1 AS two, max(f3) AS max_float, min(f3) AS min_float
  FROM TEMP_GROUP
  GROUP BY two
  ORDER BY two, max_float, min_float
--# describe
SELECT f1 AS two, (max(f3) + 1) AS max_plus_1, (min(f3) - 1) AS min_minus_1
  FROM TEMP_GROUP
  GROUP BY f1
  ORDER BY two, min_minus_1
--# describe
SELECT f1 AS two,
       max(f2) + min(f2) AS max_plus_min,
       min(f3) - 1 AS min_minus_1
  FROM TEMP_GROUP
  GROUP BY f1
  ORDER BY two, min_minus_1

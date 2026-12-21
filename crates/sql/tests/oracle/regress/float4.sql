-- Ported from PostgreSQL 17 src/test/regress/sql/float4.sql (PostgreSQL
-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then
-- each query statement, described; 2 left out that use a psql
-- variable (0) or fail in Postgres only for an object of the suite
-- not ported.
CREATE TABLE CHAR_TBL(f1 char(4));
CREATE TABLE FLOAT8_TBL(f1 float8);
CREATE TABLE INT2_TBL(f1 int2);
CREATE TABLE INT4_TBL(f1 int4);
CREATE TABLE INT8_TBL(q1 int8, q2 int8);
CREATE TABLE TEXT_TBL (f1 text);
CREATE TABLE VARCHAR_TBL(f1 varchar(4));
CREATE TABLE FLOAT4_TBL (f1  float4);
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('    0.0')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('1004.30   ')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('     -34.84    ')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('1.2345678901234e+20')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('1.2345678901234e-20')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('10e70')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('-10e70')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('10e-70')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('-10e-70')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('10e70'::float8)
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('-10e70'::float8)
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('10e-70'::float8)
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('-10e-70'::float8)
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('10e400')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('-10e400')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('10e-400')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('-10e-400')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('       ')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('xyz')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('5.0.0')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('5 . 0')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('5.   0')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('     - 3.0')
--# describe
INSERT INTO FLOAT4_TBL(f1) VALUES ('123            5')
--# describe
SELECT pg_input_is_valid('34.5', 'float4')
--# describe
SELECT pg_input_is_valid('xyz', 'float4')
--# describe
SELECT pg_input_is_valid('1e400', 'float4')
--# describe
SELECT * FROM pg_input_error_info('1e400', 'float4')
--# describe
SELECT 'NaN'::float4
--# describe
SELECT 'nan'::float4
--# describe
SELECT '   NAN  '::float4
--# describe
SELECT 'infinity'::float4
--# describe
SELECT '          -INFINiTY   '::float4
--# describe
SELECT 'N A N'::float4
--# describe
SELECT 'NaN x'::float4
--# describe
SELECT ' INFINITY    x'::float4
--# describe
SELECT 'Infinity'::float4 + 100.0
--# describe
SELECT 'Infinity'::float4 / 'Infinity'::float4
--# describe
SELECT '42'::float4 / 'Infinity'::float4
--# describe
SELECT 'nan'::float4 / 'nan'::float4
--# describe
SELECT 'nan'::float4 / '0'::float4
--# describe
SELECT 'nan'::numeric::float4
--# describe
SELECT * FROM FLOAT4_TBL
--# describe
SELECT f.* FROM FLOAT4_TBL f WHERE f.f1 <> '1004.3'
--# describe
SELECT f.* FROM FLOAT4_TBL f WHERE f.f1 = '1004.3'
--# describe
SELECT f.* FROM FLOAT4_TBL f WHERE '1004.3' > f.f1
--# describe
SELECT f.* FROM FLOAT4_TBL f WHERE  f.f1 < '1004.3'
--# describe
SELECT f.* FROM FLOAT4_TBL f WHERE '1004.3' >= f.f1
--# describe
SELECT f.* FROM FLOAT4_TBL f WHERE  f.f1 <= '1004.3'
--# describe
SELECT f.f1, f.f1 * '-10' AS x FROM FLOAT4_TBL f
   WHERE f.f1 > '0.0'
--# describe
SELECT f.f1, f.f1 + '-10' AS x FROM FLOAT4_TBL f
   WHERE f.f1 > '0.0'
--# describe
SELECT f.f1, f.f1 / '-10' AS x FROM FLOAT4_TBL f
   WHERE f.f1 > '0.0'
--# describe
SELECT f.f1, f.f1 - '-10' AS x FROM FLOAT4_TBL f
   WHERE f.f1 > '0.0'
--# describe
SELECT f.f1 / '0.0' from FLOAT4_TBL f
--# describe
SELECT * FROM FLOAT4_TBL
--# describe
SELECT f.f1, @f.f1 AS abs_f1 FROM FLOAT4_TBL f
--# describe
UPDATE FLOAT4_TBL
   SET f1 = FLOAT4_TBL.f1 * '-1'
   WHERE FLOAT4_TBL.f1 > '0.0'
--# describe
SELECT * FROM FLOAT4_TBL
--# describe
SELECT '32767.4'::float4::int2
--# describe
SELECT '32767.6'::float4::int2
--# describe
SELECT '-32768.4'::float4::int2
--# describe
SELECT '-32768.6'::float4::int2
--# describe
SELECT '2147483520'::float4::int4
--# describe
SELECT '2147483647'::float4::int4
--# describe
SELECT '-2147483648.5'::float4::int4
--# describe
SELECT '-2147483900'::float4::int4
--# describe
SELECT '9223369837831520256'::float4::int8
--# describe
SELECT '9223372036854775807'::float4::int8
--# describe
SELECT '-9223372036854775808.5'::float4::int8
--# describe
SELECT '-9223380000000000000'::float4::int8
--# describe
SELECT float4send('5e-20'::float4)
--# describe
SELECT float4send('67e14'::float4)
--# describe
SELECT float4send('985e15'::float4)
--# describe
SELECT float4send('55895e-16'::float4)
--# describe
SELECT float4send('7038531e-32'::float4)
--# describe
SELECT float4send('702990899e-20'::float4)
--# describe
SELECT float4send('3e-23'::float4)
--# describe
SELECT float4send('57e18'::float4)
--# describe
SELECT float4send('789e-35'::float4)
--# describe
SELECT float4send('2539e-18'::float4)
--# describe
SELECT float4send('76173e28'::float4)
--# describe
SELECT float4send('887745e-11'::float4)
--# describe
SELECT float4send('5382571e-37'::float4)
--# describe
SELECT float4send('82381273e-35'::float4)
--# describe
SELECT float4send('750486563e-38'::float4)
--# describe
SELECT float4send('1.17549435e-38'::float4)
--# describe
SELECT float4send('1.1754944e-38'::float4)

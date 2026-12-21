-- Ported from PostgreSQL 17 src/test/regress/sql/float8.sql (PostgreSQL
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
--# describe
INSERT INTO FLOAT8_TBL(f1) VALUES ('    0.0   ')
--# describe
INSERT INTO FLOAT8_TBL(f1) VALUES ('1004.30  ')
--# describe
INSERT INTO FLOAT8_TBL(f1) VALUES ('   -34.84')
--# describe
INSERT INTO FLOAT8_TBL(f1) VALUES ('1.2345678901234e+200')
--# describe
INSERT INTO FLOAT8_TBL(f1) VALUES ('1.2345678901234e-200')
--# describe
SELECT '10e400'::float8
--# describe
SELECT '-10e400'::float8
--# describe
SELECT '10e-400'::float8
--# describe
SELECT '-10e-400'::float8
--# describe
SELECT float8send('2.2250738585072014E-308'::float8)
--# describe
INSERT INTO FLOAT8_TBL(f1) VALUES ('')
--# describe
INSERT INTO FLOAT8_TBL(f1) VALUES ('     ')
--# describe
INSERT INTO FLOAT8_TBL(f1) VALUES ('xyz')
--# describe
INSERT INTO FLOAT8_TBL(f1) VALUES ('5.0.0')
--# describe
INSERT INTO FLOAT8_TBL(f1) VALUES ('5 . 0')
--# describe
INSERT INTO FLOAT8_TBL(f1) VALUES ('5.   0')
--# describe
INSERT INTO FLOAT8_TBL(f1) VALUES ('    - 3')
--# describe
INSERT INTO FLOAT8_TBL(f1) VALUES ('123           5')
--# describe
SELECT pg_input_is_valid('34.5', 'float8')
--# describe
SELECT pg_input_is_valid('xyz', 'float8')
--# describe
SELECT pg_input_is_valid('1e4000', 'float8')
--# describe
SELECT * FROM pg_input_error_info('1e4000', 'float8')
--# describe
SELECT 'NaN'::float8
--# describe
SELECT 'nan'::float8
--# describe
SELECT '   NAN  '::float8
--# describe
SELECT 'infinity'::float8
--# describe
SELECT '          -INFINiTY   '::float8
--# describe
SELECT 'N A N'::float8
--# describe
SELECT 'NaN x'::float8
--# describe
SELECT ' INFINITY    x'::float8
--# describe
SELECT 'Infinity'::float8 + 100.0
--# describe
SELECT 'Infinity'::float8 / 'Infinity'::float8
--# describe
SELECT '42'::float8 / 'Infinity'::float8
--# describe
SELECT 'nan'::float8 / 'nan'::float8
--# describe
SELECT 'nan'::float8 / '0'::float8
--# describe
SELECT 'nan'::numeric::float8
--# describe
SELECT * FROM FLOAT8_TBL
--# describe
SELECT f.* FROM FLOAT8_TBL f WHERE f.f1 <> '1004.3'
--# describe
SELECT f.* FROM FLOAT8_TBL f WHERE f.f1 = '1004.3'
--# describe
SELECT f.* FROM FLOAT8_TBL f WHERE '1004.3' > f.f1
--# describe
SELECT f.* FROM FLOAT8_TBL f WHERE  f.f1 < '1004.3'
--# describe
SELECT f.* FROM FLOAT8_TBL f WHERE '1004.3' >= f.f1
--# describe
SELECT f.* FROM FLOAT8_TBL f WHERE  f.f1 <= '1004.3'
--# describe
SELECT f.f1, f.f1 * '-10' AS x
   FROM FLOAT8_TBL f
   WHERE f.f1 > '0.0'
--# describe
SELECT f.f1, f.f1 + '-10' AS x
   FROM FLOAT8_TBL f
   WHERE f.f1 > '0.0'
--# describe
SELECT f.f1, f.f1 / '-10' AS x
   FROM FLOAT8_TBL f
   WHERE f.f1 > '0.0'
--# describe
SELECT f.f1, f.f1 - '-10' AS x
   FROM FLOAT8_TBL f
   WHERE f.f1 > '0.0'
--# describe
SELECT f.f1 ^ '2.0' AS square_f1
   FROM FLOAT8_TBL f where f.f1 = '1004.3'
--# describe
SELECT f.f1, @f.f1 AS abs_f1
   FROM FLOAT8_TBL f
--# describe
SELECT f.f1, trunc(f.f1) AS trunc_f1
   FROM FLOAT8_TBL f
--# describe
SELECT f.f1, round(f.f1) AS round_f1
   FROM FLOAT8_TBL f
--# describe
select ceil(f1) as ceil_f1 from float8_tbl f
--# describe
select ceiling(f1) as ceiling_f1 from float8_tbl f
--# describe
select floor(f1) as floor_f1 from float8_tbl f
--# describe
select sign(f1) as sign_f1 from float8_tbl f
--# describe
SELECT sqrt(float8 '64') AS eight
--# describe
SELECT |/ float8 '64' AS eight
--# describe
SELECT f.f1, |/f.f1 AS sqrt_f1
   FROM FLOAT8_TBL f
   WHERE f.f1 > '0.0'
--# describe
SELECT power(float8 '144', float8 '0.5')
--# describe
SELECT power(float8 'NaN', float8 '0.5')
--# describe
SELECT power(float8 '144', float8 'NaN')
--# describe
SELECT power(float8 'NaN', float8 'NaN')
--# describe
SELECT power(float8 '-1', float8 'NaN')
--# describe
SELECT power(float8 '1', float8 'NaN')
--# describe
SELECT power(float8 'NaN', float8 '0')
--# describe
SELECT power(float8 'inf', float8 '0')
--# describe
SELECT power(float8 '-inf', float8 '0')
--# describe
SELECT power(float8 '0', float8 'inf')
--# describe
SELECT power(float8 '0', float8 '-inf')
--# describe
SELECT power(float8 '1', float8 'inf')
--# describe
SELECT power(float8 '1', float8 '-inf')
--# describe
SELECT power(float8 '-1', float8 'inf')
--# describe
SELECT power(float8 '-1', float8 '-inf')
--# describe
SELECT power(float8 '0.1', float8 'inf')
--# describe
SELECT power(float8 '-0.1', float8 'inf')
--# describe
SELECT power(float8 '1.1', float8 'inf')
--# describe
SELECT power(float8 '-1.1', float8 'inf')
--# describe
SELECT power(float8 '0.1', float8 '-inf')
--# describe
SELECT power(float8 '-0.1', float8 '-inf')
--# describe
SELECT power(float8 '1.1', float8 '-inf')
--# describe
SELECT power(float8 '-1.1', float8 '-inf')
--# describe
SELECT power(float8 'inf', float8 '-2')
--# describe
SELECT power(float8 'inf', float8 '2')
--# describe
SELECT power(float8 'inf', float8 'inf')
--# describe
SELECT power(float8 'inf', float8 '-inf')
--# describe
SELECT power(float8 '-inf', float8 '-2') = '0'
--# describe
SELECT power(float8 '-inf', float8 '-3')
--# describe
SELECT power(float8 '-inf', float8 '2')
--# describe
SELECT power(float8 '-inf', float8 '3')
--# describe
SELECT power(float8 '-inf', float8 '3.5')
--# describe
SELECT power(float8 '-inf', float8 'inf')
--# describe
SELECT power(float8 '-inf', float8 '-inf')
--# describe
SELECT f.f1, exp(ln(f.f1)) AS exp_ln_f1
   FROM FLOAT8_TBL f
   WHERE f.f1 > '0.0'
--# describe
SELECT exp('inf'::float8), exp('-inf'::float8), exp('nan'::float8)
--# describe
SELECT ||/ float8 '27' AS three
--# describe
SELECT f.f1, ||/f.f1 AS cbrt_f1 FROM FLOAT8_TBL f
--# describe
SELECT * FROM FLOAT8_TBL
--# describe
UPDATE FLOAT8_TBL
   SET f1 = FLOAT8_TBL.f1 * '-1'
   WHERE FLOAT8_TBL.f1 > '0.0'
--# describe
SELECT f.f1 * '1e200' from FLOAT8_TBL f
--# describe
SELECT f.f1 ^ '1e200' from FLOAT8_TBL f
--# describe
SELECT 0 ^ 0 + 0 ^ 1 + 0 ^ 0.0 + 0 ^ 0.5
--# describe
SELECT ln(f.f1) from FLOAT8_TBL f where f.f1 = '0.0'
--# describe
SELECT ln(f.f1) from FLOAT8_TBL f where f.f1 < '0.0'
--# describe
SELECT exp(f.f1) from FLOAT8_TBL f
--# describe
SELECT f.f1 / '0.0' from FLOAT8_TBL f
--# describe
SELECT * FROM FLOAT8_TBL
--# describe
SELECT sinh(float8 '1')
--# describe
SELECT cosh(float8 '1')
--# describe
SELECT tanh(float8 '1')
--# describe
SELECT asinh(float8 '1')
--# describe
SELECT acosh(float8 '2')
--# describe
SELECT atanh(float8 '0.5')
--# describe
SELECT sinh(float8 'infinity')
--# describe
SELECT sinh(float8 '-infinity')
--# describe
SELECT sinh(float8 'nan')
--# describe
SELECT cosh(float8 'infinity')
--# describe
SELECT cosh(float8 '-infinity')
--# describe
SELECT cosh(float8 'nan')
--# describe
SELECT tanh(float8 'infinity')
--# describe
SELECT tanh(float8 '-infinity')
--# describe
SELECT tanh(float8 'nan')
--# describe
SELECT asinh(float8 'infinity')
--# describe
SELECT asinh(float8 '-infinity')
--# describe
SELECT asinh(float8 'nan')
--# describe
SELECT acosh(float8 '-infinity')
--# describe
SELECT acosh(float8 'nan')
--# describe
SELECT atanh(float8 'infinity')
--# describe
SELECT atanh(float8 '-infinity')
--# describe
SELECT atanh(float8 'nan')
--# describe
SELECT x,
       erf(x),
       erfc(x)
FROM (VALUES (float8 '-infinity'),
      (-28), (-6), (-3.4), (-2.1), (-1.1), (-0.45),
      (-1.2e-9), (-2.3e-13), (-1.2e-17), (0),
      (1.2e-17), (2.3e-13), (1.2e-9),
      (0.45), (1.1), (2.1), (3.4), (6), (28),
      (float8 'infinity'), (float8 'nan')) AS t(x)
--# describe
INSERT INTO FLOAT8_TBL(f1) VALUES ('10e400')
--# describe
INSERT INTO FLOAT8_TBL(f1) VALUES ('-10e400')
--# describe
INSERT INTO FLOAT8_TBL(f1) VALUES ('10e-400')
--# describe
INSERT INTO FLOAT8_TBL(f1) VALUES ('-10e-400')
--# describe
SELECT * FROM FLOAT8_TBL
--# describe
SELECT '32767.4'::float8::int2
--# describe
SELECT '32767.6'::float8::int2
--# describe
SELECT '-32768.4'::float8::int2
--# describe
SELECT '-32768.6'::float8::int2
--# describe
SELECT '2147483647.4'::float8::int4
--# describe
SELECT '2147483647.6'::float8::int4
--# describe
SELECT '-2147483648.4'::float8::int4
--# describe
SELECT '-2147483648.6'::float8::int4
--# describe
SELECT '9223372036854773760'::float8::int8
--# describe
SELECT '9223372036854775807'::float8::int8
--# describe
SELECT '-9223372036854775808.5'::float8::int8
--# describe
SELECT '-9223372036854780000'::float8::int8
--# describe
SELECT x,
       sind(x),
       sind(x) IN (-1,-0.5,0,0.5,1) AS sind_exact
FROM (VALUES (0), (30), (90), (150), (180),
      (210), (270), (330), (360)) AS t(x)
--# describe
SELECT x,
       cosd(x),
       cosd(x) IN (-1,-0.5,0,0.5,1) AS cosd_exact
FROM (VALUES (0), (60), (90), (120), (180),
      (240), (270), (300), (360)) AS t(x)
--# describe
SELECT x,
       tand(x),
       tand(x) IN ('-Infinity'::float8,-1,0,
                   1,'Infinity'::float8) AS tand_exact,
       cotd(x),
       cotd(x) IN ('-Infinity'::float8,-1,0,
                   1,'Infinity'::float8) AS cotd_exact
FROM (VALUES (0), (45), (90), (135), (180),
      (225), (270), (315), (360)) AS t(x)
--# describe
SELECT x,
       asind(x),
       asind(x) IN (-90,-30,0,30,90) AS asind_exact,
       acosd(x),
       acosd(x) IN (0,60,90,120,180) AS acosd_exact
FROM (VALUES (-1), (-0.5), (0), (0.5), (1)) AS t(x)
--# describe
SELECT x,
       atand(x),
       atand(x) IN (-90,-45,0,45,90) AS atand_exact
FROM (VALUES ('-Infinity'::float8), (-1), (0), (1),
      ('Infinity'::float8)) AS t(x)
--# describe
SELECT x, y,
       atan2d(y, x),
       atan2d(y, x) IN (-90,0,90,180) AS atan2d_exact
FROM (SELECT 10*cosd(a), 10*sind(a)
      FROM generate_series(0, 360, 90) AS t(a)) AS t(x,y)

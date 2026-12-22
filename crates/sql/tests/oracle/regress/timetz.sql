-- Ported from PostgreSQL 17 src/test/regress/sql/timetz.sql (PostgreSQL
-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then
-- each query statement, described; 1 left out that use a psql
-- variable (0) or fail in Postgres only for an object of the suite
-- not ported.
CREATE TABLE CHAR_TBL(f1 char(4));
CREATE TABLE FLOAT8_TBL(f1 float8);
CREATE TABLE INT2_TBL(f1 int2);
CREATE TABLE INT4_TBL(f1 int4);
CREATE TABLE INT8_TBL(q1 int8, q2 int8);
CREATE TABLE TEXT_TBL (f1 text);
CREATE TABLE VARCHAR_TBL(f1 varchar(4));
CREATE TABLE TIMETZ_TBL (f1 time(2) with time zone);
--# describe
INSERT INTO TIMETZ_TBL VALUES ('00:01 PDT')
--# describe
INSERT INTO TIMETZ_TBL VALUES ('01:00 PDT')
--# describe
INSERT INTO TIMETZ_TBL VALUES ('02:03 PDT')
--# describe
INSERT INTO TIMETZ_TBL VALUES ('07:07 PST')
--# describe
INSERT INTO TIMETZ_TBL VALUES ('08:08 EDT')
--# describe
INSERT INTO TIMETZ_TBL VALUES ('11:59 PDT')
--# describe
INSERT INTO TIMETZ_TBL VALUES ('12:00 PDT')
--# describe
INSERT INTO TIMETZ_TBL VALUES ('12:01 PDT')
--# describe
INSERT INTO TIMETZ_TBL VALUES ('23:59 PDT')
--# describe
INSERT INTO TIMETZ_TBL VALUES ('11:59:59.99 PM PDT')
--# describe
INSERT INTO TIMETZ_TBL VALUES ('2003-03-07 15:36:39 America/New_York')
--# describe
INSERT INTO TIMETZ_TBL VALUES ('2003-07-07 15:36:39 America/New_York')
--# describe
INSERT INTO TIMETZ_TBL VALUES ('15:36:39 America/New_York')
--# describe
INSERT INTO TIMETZ_TBL VALUES ('15:36:39 m2')
--# describe
INSERT INTO TIMETZ_TBL VALUES ('15:36:39 MSK m2')
--# describe
SELECT f1 AS "Time TZ" FROM TIMETZ_TBL
--# describe
SELECT f1 AS "Three" FROM TIMETZ_TBL WHERE f1 < '05:06:07-07'
--# describe
SELECT f1 AS "Seven" FROM TIMETZ_TBL WHERE f1 > '05:06:07-07'
--# describe
SELECT f1 AS "None" FROM TIMETZ_TBL WHERE f1 < '00:00-07'
--# describe
SELECT f1 AS "Ten" FROM TIMETZ_TBL WHERE f1 >= '00:00-07'
--# describe
SELECT '23:59:59.999999 PDT'::timetz
--# describe
SELECT '23:59:59.9999999 PDT'::timetz
--# describe
SELECT '23:59:60 PDT'::timetz
--# describe
SELECT '24:00:00 PDT'::timetz
--# describe
SELECT '24:00:00.01 PDT'::timetz
--# describe
SELECT '23:59:60.01 PDT'::timetz
--# describe
SELECT '24:01:00 PDT'::timetz
--# describe
SELECT '25:00:00 PDT'::timetz
--# describe
SELECT pg_input_is_valid('12:00:00 PDT', 'timetz')
--# describe
SELECT pg_input_is_valid('25:00:00 PDT', 'timetz')
--# describe
SELECT pg_input_is_valid('15:36:39 America/New_York', 'timetz')
--# describe
SELECT * FROM pg_input_error_info('25:00:00 PDT', 'timetz')
--# describe
SELECT * FROM pg_input_error_info('15:36:39 America/New_York', 'timetz')
--# describe
SELECT f1 + time with time zone '00:01' AS "Illegal" FROM TIMETZ_TBL
--# describe
SELECT EXTRACT(MICROSECOND FROM TIME WITH TIME ZONE '2020-05-26 13:30:25.575401-04')
--# describe
SELECT EXTRACT(MILLISECOND FROM TIME WITH TIME ZONE '2020-05-26 13:30:25.575401-04')
--# describe
SELECT EXTRACT(SECOND      FROM TIME WITH TIME ZONE '2020-05-26 13:30:25.575401-04')
--# describe
SELECT EXTRACT(MINUTE      FROM TIME WITH TIME ZONE '2020-05-26 13:30:25.575401-04')
--# describe
SELECT EXTRACT(HOUR        FROM TIME WITH TIME ZONE '2020-05-26 13:30:25.575401-04')
--# describe
SELECT EXTRACT(DAY         FROM TIME WITH TIME ZONE '2020-05-26 13:30:25.575401-04')
--# describe
SELECT EXTRACT(FORTNIGHT   FROM TIME WITH TIME ZONE '2020-05-26 13:30:25.575401-04')
--# describe
SELECT EXTRACT(TIMEZONE    FROM TIME WITH TIME ZONE '2020-05-26 13:30:25.575401-04:30')
--# describe
SELECT EXTRACT(TIMEZONE_HOUR   FROM TIME WITH TIME ZONE '2020-05-26 13:30:25.575401-04:30')
--# describe
SELECT EXTRACT(TIMEZONE_MINUTE FROM TIME WITH TIME ZONE '2020-05-26 13:30:25.575401-04:30')
--# describe
SELECT EXTRACT(EPOCH       FROM TIME WITH TIME ZONE '2020-05-26 13:30:25.575401-04')
--# describe
SELECT date_part('microsecond', TIME WITH TIME ZONE '2020-05-26 13:30:25.575401-04')
--# describe
SELECT date_part('millisecond', TIME WITH TIME ZONE '2020-05-26 13:30:25.575401-04')
--# describe
SELECT date_part('second',      TIME WITH TIME ZONE '2020-05-26 13:30:25.575401-04')
--# describe
SELECT date_part('epoch',       TIME WITH TIME ZONE '2020-05-26 13:30:25.575401-04')
--# describe
SELECT pg_get_viewdef('timetz_local_view', true)
--# describe
SELECT f1 AS dat,
       f1 AT TIME ZONE 'UTC+10' AS dat_at_tz,
       f1 AT TIME ZONE INTERVAL '-10:00' AS dat_at_int
  FROM TIMETZ_TBL
  ORDER BY f1

-- Ported from PostgreSQL 17 src/test/regress/sql/time.sql (PostgreSQL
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
CREATE TABLE TIME_TBL (f1 time(2));
--# describe
INSERT INTO TIME_TBL VALUES ('00:00')
--# describe
INSERT INTO TIME_TBL VALUES ('01:00')
--# describe
INSERT INTO TIME_TBL VALUES ('02:03 PST')
--# describe
INSERT INTO TIME_TBL VALUES ('11:59 EDT')
--# describe
INSERT INTO TIME_TBL VALUES ('12:00')
--# describe
INSERT INTO TIME_TBL VALUES ('12:01')
--# describe
INSERT INTO TIME_TBL VALUES ('23:59')
--# describe
INSERT INTO TIME_TBL VALUES ('11:59:59.99 PM')
--# describe
INSERT INTO TIME_TBL VALUES ('2003-03-07 15:36:39 America/New_York')
--# describe
INSERT INTO TIME_TBL VALUES ('2003-07-07 15:36:39 America/New_York')
--# describe
INSERT INTO TIME_TBL VALUES ('15:36:39 America/New_York')
--# describe
SELECT f1 AS "Time" FROM TIME_TBL
--# describe
SELECT f1 AS "Three" FROM TIME_TBL WHERE f1 < '05:06:07'
--# describe
SELECT f1 AS "Five" FROM TIME_TBL WHERE f1 > '05:06:07'
--# describe
SELECT f1 AS "None" FROM TIME_TBL WHERE f1 < '00:00'
--# describe
SELECT f1 AS "Eight" FROM TIME_TBL WHERE f1 >= '00:00'
--# describe
SELECT '23:59:59.999999'::time
--# describe
SELECT '23:59:59.9999999'::time
--# describe
SELECT '23:59:60'::time
--# describe
SELECT '24:00:00'::time
--# describe
SELECT '24:00:00.01'::time
--# describe
SELECT '23:59:60.01'::time
--# describe
SELECT '24:01:00'::time
--# describe
SELECT '25:00:00'::time
--# describe
SELECT pg_input_is_valid('12:00:00', 'time')
--# describe
SELECT pg_input_is_valid('25:00:00', 'time')
--# describe
SELECT pg_input_is_valid('15:36:39 America/New_York', 'time')
--# describe
SELECT * FROM pg_input_error_info('25:00:00', 'time')
--# describe
SELECT * FROM pg_input_error_info('15:36:39 America/New_York', 'time')
--# describe
SELECT f1 + time '00:01' AS "Illegal" FROM TIME_TBL
--# describe
SELECT EXTRACT(MICROSECOND FROM TIME '2020-05-26 13:30:25.575401')
--# describe
SELECT EXTRACT(MILLISECOND FROM TIME '2020-05-26 13:30:25.575401')
--# describe
SELECT EXTRACT(SECOND      FROM TIME '2020-05-26 13:30:25.575401')
--# describe
SELECT EXTRACT(MINUTE      FROM TIME '2020-05-26 13:30:25.575401')
--# describe
SELECT EXTRACT(HOUR        FROM TIME '2020-05-26 13:30:25.575401')
--# describe
SELECT EXTRACT(DAY         FROM TIME '2020-05-26 13:30:25.575401')
--# describe
SELECT EXTRACT(FORTNIGHT   FROM TIME '2020-05-26 13:30:25.575401')
--# describe
SELECT EXTRACT(TIMEZONE    FROM TIME '2020-05-26 13:30:25.575401')
--# describe
SELECT EXTRACT(EPOCH       FROM TIME '2020-05-26 13:30:25.575401')
--# describe
SELECT date_part('microsecond', TIME '2020-05-26 13:30:25.575401')
--# describe
SELECT date_part('millisecond', TIME '2020-05-26 13:30:25.575401')
--# describe
SELECT date_part('second',      TIME '2020-05-26 13:30:25.575401')
--# describe
SELECT date_part('epoch',       TIME '2020-05-26 13:30:25.575401')

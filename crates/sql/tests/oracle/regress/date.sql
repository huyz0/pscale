-- Ported from PostgreSQL 17 src/test/regress/sql/date.sql (PostgreSQL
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
CREATE TABLE DATE_TBL (f1 date);
--# describe
INSERT INTO DATE_TBL VALUES ('1957-04-09')
--# describe
INSERT INTO DATE_TBL VALUES ('1957-06-13')
--# describe
INSERT INTO DATE_TBL VALUES ('1996-02-28')
--# describe
INSERT INTO DATE_TBL VALUES ('1996-02-29')
--# describe
INSERT INTO DATE_TBL VALUES ('1996-03-01')
--# describe
INSERT INTO DATE_TBL VALUES ('1996-03-02')
--# describe
INSERT INTO DATE_TBL VALUES ('1997-02-28')
--# describe
INSERT INTO DATE_TBL VALUES ('1997-02-29')
--# describe
INSERT INTO DATE_TBL VALUES ('1997-03-01')
--# describe
INSERT INTO DATE_TBL VALUES ('1997-03-02')
--# describe
INSERT INTO DATE_TBL VALUES ('2000-04-01')
--# describe
INSERT INTO DATE_TBL VALUES ('2000-04-02')
--# describe
INSERT INTO DATE_TBL VALUES ('2000-04-03')
--# describe
INSERT INTO DATE_TBL VALUES ('2038-04-08')
--# describe
INSERT INTO DATE_TBL VALUES ('2039-04-09')
--# describe
INSERT INTO DATE_TBL VALUES ('2040-04-10')
--# describe
INSERT INTO DATE_TBL VALUES ('2040-04-10 BC')
--# describe
SELECT f1 FROM DATE_TBL
--# describe
SELECT f1 FROM DATE_TBL WHERE f1 < '2000-01-01'
--# describe
SELECT f1 FROM DATE_TBL
  WHERE f1 BETWEEN '2000-01-01' AND '2001-01-01'
--# describe
SELECT date 'January 8, 1999'
--# describe
SELECT date '1999-01-08'
--# describe
SELECT date '1999-01-18'
--# describe
SELECT date '1/8/1999'
--# describe
SELECT date '1/18/1999'
--# describe
SELECT date '18/1/1999'
--# describe
SELECT date '01/02/03'
--# describe
SELECT date '19990108'
--# describe
SELECT date '990108'
--# describe
SELECT date '1999.008'
--# describe
SELECT date 'J2451187'
--# describe
SELECT date 'January 8, 99 BC'
--# describe
SELECT date '99-Jan-08'
--# describe
SELECT date '1999-Jan-08'
--# describe
SELECT date '08-Jan-99'
--# describe
SELECT date '08-Jan-1999'
--# describe
SELECT date 'Jan-08-99'
--# describe
SELECT date 'Jan-08-1999'
--# describe
SELECT date '99-08-Jan'
--# describe
SELECT date '1999-08-Jan'
--# describe
SELECT date '99 Jan 08'
--# describe
SELECT date '1999 Jan 08'
--# describe
SELECT date '08 Jan 99'
--# describe
SELECT date '08 Jan 1999'
--# describe
SELECT date 'Jan 08 99'
--# describe
SELECT date 'Jan 08 1999'
--# describe
SELECT date '99 08 Jan'
--# describe
SELECT date '1999 08 Jan'
--# describe
SELECT date '99-01-08'
--# describe
SELECT date '1999-01-08'
--# describe
SELECT date '08-01-99'
--# describe
SELECT date '08-01-1999'
--# describe
SELECT date '01-08-99'
--# describe
SELECT date '01-08-1999'
--# describe
SELECT date '99-08-01'
--# describe
SELECT date '1999-08-01'
--# describe
SELECT date '99 01 08'
--# describe
SELECT date '1999 01 08'
--# describe
SELECT date '08 01 99'
--# describe
SELECT date '08 01 1999'
--# describe
SELECT date '01 08 99'
--# describe
SELECT date '01 08 1999'
--# describe
SELECT date '99 08 01'
--# describe
SELECT date '1999 08 01'
--# describe
SELECT date 'January 8, 1999'
--# describe
SELECT date '1999-01-08'
--# describe
SELECT date '1999-01-18'
--# describe
SELECT date '1/8/1999'
--# describe
SELECT date '1/18/1999'
--# describe
SELECT date '18/1/1999'
--# describe
SELECT date '01/02/03'
--# describe
SELECT date '19990108'
--# describe
SELECT date '990108'
--# describe
SELECT date '1999.008'
--# describe
SELECT date 'J2451187'
--# describe
SELECT date 'January 8, 99 BC'
--# describe
SELECT date '99-Jan-08'
--# describe
SELECT date '1999-Jan-08'
--# describe
SELECT date '08-Jan-99'
--# describe
SELECT date '08-Jan-1999'
--# describe
SELECT date 'Jan-08-99'
--# describe
SELECT date 'Jan-08-1999'
--# describe
SELECT date '99-08-Jan'
--# describe
SELECT date '1999-08-Jan'
--# describe
SELECT date '99 Jan 08'
--# describe
SELECT date '1999 Jan 08'
--# describe
SELECT date '08 Jan 99'
--# describe
SELECT date '08 Jan 1999'
--# describe
SELECT date 'Jan 08 99'
--# describe
SELECT date 'Jan 08 1999'
--# describe
SELECT date '99 08 Jan'
--# describe
SELECT date '1999 08 Jan'
--# describe
SELECT date '99-01-08'
--# describe
SELECT date '1999-01-08'
--# describe
SELECT date '08-01-99'
--# describe
SELECT date '08-01-1999'
--# describe
SELECT date '01-08-99'
--# describe
SELECT date '01-08-1999'
--# describe
SELECT date '99-08-01'
--# describe
SELECT date '1999-08-01'
--# describe
SELECT date '99 01 08'
--# describe
SELECT date '1999 01 08'
--# describe
SELECT date '08 01 99'
--# describe
SELECT date '08 01 1999'
--# describe
SELECT date '01 08 99'
--# describe
SELECT date '01 08 1999'
--# describe
SELECT date '99 08 01'
--# describe
SELECT date '1999 08 01'
--# describe
SELECT date 'January 8, 1999'
--# describe
SELECT date '1999-01-08'
--# describe
SELECT date '1999-01-18'
--# describe
SELECT date '1/8/1999'
--# describe
SELECT date '1/18/1999'
--# describe
SELECT date '18/1/1999'
--# describe
SELECT date '01/02/03'
--# describe
SELECT date '19990108'
--# describe
SELECT date '990108'
--# describe
SELECT date '1999.008'
--# describe
SELECT date 'J2451187'
--# describe
SELECT date 'January 8, 99 BC'
--# describe
SELECT date '99-Jan-08'
--# describe
SELECT date '1999-Jan-08'
--# describe
SELECT date '08-Jan-99'
--# describe
SELECT date '08-Jan-1999'
--# describe
SELECT date 'Jan-08-99'
--# describe
SELECT date 'Jan-08-1999'
--# describe
SELECT date '99-08-Jan'
--# describe
SELECT date '1999-08-Jan'
--# describe
SELECT date '99 Jan 08'
--# describe
SELECT date '1999 Jan 08'
--# describe
SELECT date '08 Jan 99'
--# describe
SELECT date '08 Jan 1999'
--# describe
SELECT date 'Jan 08 99'
--# describe
SELECT date 'Jan 08 1999'
--# describe
SELECT date '99 08 Jan'
--# describe
SELECT date '1999 08 Jan'
--# describe
SELECT date '99-01-08'
--# describe
SELECT date '1999-01-08'
--# describe
SELECT date '08-01-99'
--# describe
SELECT date '08-01-1999'
--# describe
SELECT date '01-08-99'
--# describe
SELECT date '01-08-1999'
--# describe
SELECT date '99-08-01'
--# describe
SELECT date '1999-08-01'
--# describe
SELECT date '99 01 08'
--# describe
SELECT date '1999 01 08'
--# describe
SELECT date '08 01 99'
--# describe
SELECT date '08 01 1999'
--# describe
SELECT date '01 08 99'
--# describe
SELECT date '01 08 1999'
--# describe
SELECT date '99 08 01'
--# describe
SELECT date '1999 08 01'
--# describe
SELECT date '4714-11-24 BC'
--# describe
SELECT date '4714-11-23 BC'
--# describe
SELECT date '5874897-12-31'
--# describe
SELECT date '5874898-01-01'
--# describe
SELECT pg_input_is_valid('now', 'date')
--# describe
SELECT pg_input_is_valid('garbage', 'date')
--# describe
SELECT pg_input_is_valid('6874898-01-01', 'date')
--# describe
SELECT * FROM pg_input_error_info('garbage', 'date')
--# describe
SELECT * FROM pg_input_error_info('6874898-01-01', 'date')
--# describe
SELECT f1 - date '2000-01-01' AS "Days From 2K" FROM DATE_TBL
--# describe
SELECT f1 - date 'epoch' AS "Days From Epoch" FROM DATE_TBL
--# describe
SELECT date 'yesterday' - date 'today' AS "One day"
--# describe
SELECT date 'today' - date 'tomorrow' AS "One day"
--# describe
SELECT date 'yesterday' - date 'tomorrow' AS "Two days"
--# describe
SELECT date 'tomorrow' - date 'today' AS "One day"
--# describe
SELECT date 'today' - date 'yesterday' AS "One day"
--# describe
SELECT date 'tomorrow' - date 'yesterday' AS "Two days"
--# describe
SELECT f1 as "date",
    date_part('year', f1) AS year,
    date_part('month', f1) AS month,
    date_part('day', f1) AS day,
    date_part('quarter', f1) AS quarter,
    date_part('decade', f1) AS decade,
    date_part('century', f1) AS century,
    date_part('millennium', f1) AS millennium,
    date_part('isoyear', f1) AS isoyear,
    date_part('week', f1) AS week,
    date_part('dow', f1) AS dow,
    date_part('isodow', f1) AS isodow,
    date_part('doy', f1) AS doy,
    date_part('julian', f1) AS julian,
    date_part('epoch', f1) AS epoch
    FROM date_tbl
--# describe
SELECT EXTRACT(EPOCH FROM DATE        '1970-01-01')
--# describe
SELECT EXTRACT(CENTURY FROM DATE '0101-12-31 BC')
--# describe
SELECT EXTRACT(CENTURY FROM DATE '0100-12-31 BC')
--# describe
SELECT EXTRACT(CENTURY FROM DATE '0001-12-31 BC')
--# describe
SELECT EXTRACT(CENTURY FROM DATE '0001-01-01')
--# describe
SELECT EXTRACT(CENTURY FROM DATE '0001-01-01 AD')
--# describe
SELECT EXTRACT(CENTURY FROM DATE '1900-12-31')
--# describe
SELECT EXTRACT(CENTURY FROM DATE '1901-01-01')
--# describe
SELECT EXTRACT(CENTURY FROM DATE '2000-12-31')
--# describe
SELECT EXTRACT(CENTURY FROM DATE '2001-01-01')
--# describe
SELECT EXTRACT(CENTURY FROM CURRENT_DATE)>=21 AS True
--# describe
SELECT EXTRACT(MILLENNIUM FROM DATE '0001-12-31 BC')
--# describe
SELECT EXTRACT(MILLENNIUM FROM DATE '0001-01-01 AD')
--# describe
SELECT EXTRACT(MILLENNIUM FROM DATE '1000-12-31')
--# describe
SELECT EXTRACT(MILLENNIUM FROM DATE '1001-01-01')
--# describe
SELECT EXTRACT(MILLENNIUM FROM DATE '2000-12-31')
--# describe
SELECT EXTRACT(MILLENNIUM FROM DATE '2001-01-01')
--# describe
SELECT EXTRACT(MILLENNIUM FROM CURRENT_DATE)
--# describe
SELECT EXTRACT(DECADE FROM DATE '1994-12-25')
--# describe
SELECT EXTRACT(DECADE FROM DATE '0010-01-01')
--# describe
SELECT EXTRACT(DECADE FROM DATE '0009-12-31')
--# describe
SELECT EXTRACT(DECADE FROM DATE '0001-01-01 BC')
--# describe
SELECT EXTRACT(DECADE FROM DATE '0002-12-31 BC')
--# describe
SELECT EXTRACT(DECADE FROM DATE '0011-01-01 BC')
--# describe
SELECT EXTRACT(DECADE FROM DATE '0012-12-31 BC')
--# describe
SELECT EXTRACT(MICROSECONDS  FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(MILLISECONDS  FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(SECOND        FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(MINUTE        FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(HOUR          FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(DAY           FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(MONTH         FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(YEAR          FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(YEAR          FROM DATE '2020-08-11 BC')
--# describe
SELECT EXTRACT(DECADE        FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(CENTURY       FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(MILLENNIUM    FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(ISOYEAR       FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(ISOYEAR       FROM DATE '2020-08-11 BC')
--# describe
SELECT EXTRACT(QUARTER       FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(WEEK          FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(DOW           FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(DOW           FROM DATE '2020-08-16')
--# describe
SELECT EXTRACT(ISODOW        FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(ISODOW        FROM DATE '2020-08-16')
--# describe
SELECT EXTRACT(DOY           FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(TIMEZONE      FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(TIMEZONE_M    FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(TIMEZONE_H    FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(EPOCH         FROM DATE '2020-08-11')
--# describe
SELECT EXTRACT(JULIAN        FROM DATE '2020-08-11')
--# describe
SELECT DATE_TRUNC('MILLENNIUM', TIMESTAMP '1970-03-20 04:30:00.00000')
--# describe
SELECT DATE_TRUNC('MILLENNIUM', DATE '1970-03-20')
--# describe
SELECT DATE_TRUNC('CENTURY', TIMESTAMP '1970-03-20 04:30:00.00000')
--# describe
SELECT DATE_TRUNC('CENTURY', DATE '1970-03-20')
--# describe
SELECT DATE_TRUNC('CENTURY', DATE '2004-08-10')
--# describe
SELECT DATE_TRUNC('CENTURY', DATE '0002-02-04')
--# describe
SELECT DATE_TRUNC('CENTURY', DATE '0055-08-10 BC')
--# describe
SELECT DATE_TRUNC('DECADE', DATE '1993-12-25')
--# describe
SELECT DATE_TRUNC('DECADE', DATE '0004-12-25')
--# describe
SELECT DATE_TRUNC('DECADE', DATE '0002-12-31 BC')
--# describe
select 'infinity'::date, '-infinity'::date
--# describe
select 'infinity'::date > 'today'::date as t
--# describe
select '-infinity'::date < 'today'::date as t
--# describe
select isfinite('infinity'::date), isfinite('-infinity'::date), isfinite('today'::date)
--# describe
select 'infinity'::date = '+infinity'::date as t
--# describe
SELECT EXTRACT(DAY FROM DATE 'infinity')
--# describe
SELECT EXTRACT(DAY FROM DATE '-infinity')
--# describe
SELECT EXTRACT(DAY           FROM DATE 'infinity')
--# describe
SELECT EXTRACT(MONTH         FROM DATE 'infinity')
--# describe
SELECT EXTRACT(QUARTER       FROM DATE 'infinity')
--# describe
SELECT EXTRACT(WEEK          FROM DATE 'infinity')
--# describe
SELECT EXTRACT(DOW           FROM DATE 'infinity')
--# describe
SELECT EXTRACT(ISODOW        FROM DATE 'infinity')
--# describe
SELECT EXTRACT(DOY           FROM DATE 'infinity')
--# describe
SELECT EXTRACT(EPOCH FROM DATE 'infinity')
--# describe
SELECT EXTRACT(EPOCH FROM DATE '-infinity')
--# describe
SELECT EXTRACT(YEAR       FROM DATE 'infinity')
--# describe
SELECT EXTRACT(DECADE     FROM DATE 'infinity')
--# describe
SELECT EXTRACT(CENTURY    FROM DATE 'infinity')
--# describe
SELECT EXTRACT(MILLENNIUM FROM DATE 'infinity')
--# describe
SELECT EXTRACT(JULIAN     FROM DATE 'infinity')
--# describe
SELECT EXTRACT(ISOYEAR    FROM DATE 'infinity')
--# describe
SELECT EXTRACT(EPOCH      FROM DATE 'infinity')
--# describe
SELECT EXTRACT(MICROSEC  FROM DATE 'infinity')
--# describe
select make_date(2013, 7, 15)
--# describe
select make_date(-44, 3, 15)
--# describe
select make_time(8, 20, 0.0)
--# describe
select make_date(0, 7, 15)
--# describe
select make_date(2013, 2, 30)
--# describe
select make_date(2013, 13, 1)
--# describe
select make_date(2013, 11, -1)
--# describe
select make_time(10, 55, 100.1)
--# describe
select make_time(24, 0, 2.1)

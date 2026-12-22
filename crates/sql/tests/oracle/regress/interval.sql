-- Ported from PostgreSQL 17 src/test/regress/sql/interval.sql (PostgreSQL
-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then
-- each query statement, described; 4 left out that use a psql
-- variable (0) or fail in Postgres only for an object of the suite
-- not ported.
CREATE TABLE CHAR_TBL(f1 char(4));
CREATE TABLE FLOAT8_TBL(f1 float8);
CREATE TABLE INT2_TBL(f1 int2);
CREATE TABLE INT4_TBL(f1 int4);
CREATE TABLE INT8_TBL(q1 int8, q2 int8);
CREATE TABLE TEXT_TBL (f1 text);
CREATE TABLE VARCHAR_TBL(f1 varchar(4));
CREATE TABLE INTERVAL_TBL (f1 interval);
CREATE TEMP TABLE INTERVAL_TBL_OF (f1 interval);
CREATE TABLE INTERVAL_MULDIV_TBL (span interval);
CREATE TABLE INFINITE_INTERVAL_TBL (i interval);
--# describe
SELECT INTERVAL '01:00' AS "One hour"
--# describe
SELECT INTERVAL '+02:00' AS "Two hours"
--# describe
SELECT INTERVAL '-08:00' AS "Eight hours"
--# describe
SELECT INTERVAL '-1 +02:03' AS "22 hours ago..."
--# describe
SELECT INTERVAL '-1 days +02:03' AS "22 hours ago..."
--# describe
SELECT INTERVAL '1.5 weeks' AS "Ten days twelve hours"
--# describe
SELECT INTERVAL '1.5 months' AS "One month 15 days"
--# describe
SELECT INTERVAL '10 years -11 month -12 days +13:14' AS "9 years..."
--# describe
SELECT INTERVAL 'infinity' AS "eternity"
--# describe
SELECT INTERVAL '-infinity' AS "beginning of time"
--# describe
INSERT INTO INTERVAL_TBL (f1) VALUES ('@ 1 minute')
--# describe
INSERT INTO INTERVAL_TBL (f1) VALUES ('@ 5 hour')
--# describe
INSERT INTO INTERVAL_TBL (f1) VALUES ('@ 10 day')
--# describe
INSERT INTO INTERVAL_TBL (f1) VALUES ('@ 34 year')
--# describe
INSERT INTO INTERVAL_TBL (f1) VALUES ('@ 3 months')
--# describe
INSERT INTO INTERVAL_TBL (f1) VALUES ('@ 14 seconds ago')
--# describe
INSERT INTO INTERVAL_TBL (f1) VALUES ('1 day 2 hours 3 minutes 4 seconds')
--# describe
INSERT INTO INTERVAL_TBL (f1) VALUES ('6 years')
--# describe
INSERT INTO INTERVAL_TBL (f1) VALUES ('5 months')
--# describe
INSERT INTO INTERVAL_TBL (f1) VALUES ('5 months 12 hours')
--# describe
INSERT INTO INTERVAL_TBL (f1) VALUES ('infinity')
--# describe
INSERT INTO INTERVAL_TBL (f1) VALUES ('-infinity')
--# describe
INSERT INTO INTERVAL_TBL (f1) VALUES ('badly formatted interval')
--# describe
INSERT INTO INTERVAL_TBL (f1) VALUES ('@ 30 eons ago')
--# describe
SELECT pg_input_is_valid('1.5 weeks', 'interval')
--# describe
SELECT pg_input_is_valid('garbage', 'interval')
--# describe
SELECT pg_input_is_valid('@ 30 eons ago', 'interval')
--# describe
SELECT * FROM pg_input_error_info('garbage', 'interval')
--# describe
SELECT * FROM pg_input_error_info('@ 30 eons ago', 'interval')
--# describe
SELECT * FROM INTERVAL_TBL
--# describe
SELECT * FROM INTERVAL_TBL
   WHERE INTERVAL_TBL.f1 <> interval '@ 10 days'
--# describe
SELECT * FROM INTERVAL_TBL
   WHERE INTERVAL_TBL.f1 <= interval '@ 5 hours'
--# describe
SELECT * FROM INTERVAL_TBL
   WHERE INTERVAL_TBL.f1 < interval '@ 1 day'
--# describe
SELECT * FROM INTERVAL_TBL
   WHERE INTERVAL_TBL.f1 = interval '@ 34 years'
--# describe
SELECT * FROM INTERVAL_TBL
   WHERE INTERVAL_TBL.f1 >= interval '@ 1 month'
--# describe
SELECT * FROM INTERVAL_TBL
   WHERE INTERVAL_TBL.f1 > interval '@ 3 seconds ago'
--# describe
SELECT r1.*, r2.*
   FROM INTERVAL_TBL r1, INTERVAL_TBL r2
   WHERE r1.f1 > r2.f1
   ORDER BY r1.f1, r2.f1
--# describe
SELECT f1, -f1 FROM INTERVAL_TBL
--# describe
SELECT -('-2147483648 months'::interval)
--# describe
SELECT -('-2147483647 months'::interval)
--# describe
SELECT -('-2147483648 days'::interval)
--# describe
SELECT -('-2147483647 days'::interval)
--# describe
SELECT -('-9223372036854775808 us'::interval)
--# describe
SELECT -('-9223372036854775807 us'::interval)
--# describe
SELECT -('-2147483647 months -2147483647 days -9223372036854775807 us'::interval)
--# describe
INSERT INTO INTERVAL_TBL_OF (f1) VALUES
  ('2147483647 days 2147483647 months'),
  ('2147483647 days -2147483648 months'),
  ('1 year'),
  ('-2147483648 days 2147483647 months'),
  ('-2147483648 days -2147483648 months')
--# describe
INSERT INTO INTERVAL_TBL_OF (f1) VALUES ('2147483648 days')
--# describe
INSERT INTO INTERVAL_TBL_OF (f1) VALUES ('-2147483649 days')
--# describe
INSERT INTO INTERVAL_TBL_OF (f1) VALUES ('2147483647 years')
--# describe
INSERT INTO INTERVAL_TBL_OF (f1) VALUES ('-2147483648 years')
--# describe
select extract(epoch from '256 microseconds'::interval * (2^55)::float8)
--# describe
SELECT r1.*, r2.*
   FROM INTERVAL_TBL_OF r1, INTERVAL_TBL_OF r2
   WHERE r1.f1 > r2.f1
   ORDER BY r1.f1, r2.f1
--# describe
SELECT f1 FROM INTERVAL_TBL_OF r1 ORDER BY f1
--# describe
SELECT f1 - f1 FROM INTERVAL_TBL_OF
--# describe
SELECT span * 0.3 AS product
FROM INTERVAL_MULDIV_TBL
--# describe
SELECT span * 8.2 AS product
FROM INTERVAL_MULDIV_TBL
--# describe
SELECT span / 10 AS quotient
FROM INTERVAL_MULDIV_TBL
--# describe
SELECT span / 100 AS quotient
FROM INTERVAL_MULDIV_TBL
--# describe
SELECT * FROM INTERVAL_TBL
--# describe
SELECT '3000000 months'::interval * 1000
--# describe
SELECT '3000000 months'::interval / 0.001
--# describe
SELECT '3000000 days'::interval * 1000
--# describe
SELECT '3000000 days'::interval / 0.001
--# describe
SELECT '1 month 2146410 days'::interval * 1000.5002
--# describe
SELECT '4611686018427387904 usec'::interval / 0.1
--# describe
select avg(f1) from interval_tbl where isfinite(f1)
--# describe
select '4 millenniums 5 centuries 4 decades 1 year 4 months 4 days 17 minutes 31 seconds'::interval
--# describe
select '100000000y 10mon -1000000000d -100000h -10min -10.000001s ago'::interval
--# describe
SELECT justify_hours(interval '6 months 3 days 52 hours 3 minutes 2 seconds') as "6 mons 5 days 4 hours 3 mins 2 seconds"
--# describe
SELECT justify_days(interval '6 months 36 days 5 hours 4 minutes 3 seconds') as "7 mons 6 days 5 hours 4 mins 3 seconds"
--# describe
SELECT justify_hours(interval '2147483647 days 24 hrs')
--# describe
SELECT justify_days(interval '2147483647 months 30 days')
--# describe
SELECT justify_interval(interval '1 month -1 hour') as "1 month -1 hour"
--# describe
SELECT justify_interval(interval '2147483647 days 24 hrs')
--# describe
SELECT justify_interval(interval '-2147483648 days -24 hrs')
--# describe
SELECT justify_interval(interval '2147483647 months 30 days')
--# describe
SELECT justify_interval(interval '-2147483648 months -30 days')
--# describe
SELECT justify_interval(interval '2147483647 months 30 days -24 hrs')
--# describe
SELECT justify_interval(interval '-2147483648 months -30 days 24 hrs')
--# describe
SELECT justify_interval(interval '2147483647 months -30 days 1440 hrs')
--# describe
SELECT justify_interval(interval '-2147483648 months 30 days -1440 hrs')
--# describe
SELECT '1 millisecond'::interval, '1 microsecond'::interval,
       '500 seconds 99 milliseconds 51 microseconds'::interval
--# describe
SELECT '3 days 5 milliseconds'::interval
--# describe
SELECT '1 second 2 seconds'::interval
--# describe
SELECT '10 milliseconds 20 milliseconds'::interval
--# describe
SELECT '5.5 seconds 3 milliseconds'::interval
--# describe
SELECT '1:20:05 5 microseconds'::interval
--# describe
SELECT '1 day 1 day'::interval
--# describe
SELECT interval '1-2'
--# describe
SELECT interval '999' second
--# describe
SELECT interval '999' minute
--# describe
SELECT interval '999' hour
--# describe
SELECT interval '999' day
--# describe
SELECT interval '999' month
--# describe
SELECT interval '1' year
--# describe
SELECT interval '2' month
--# describe
SELECT interval '3' day
--# describe
SELECT interval '4' hour
--# describe
SELECT interval '5' minute
--# describe
SELECT interval '6' second
--# describe
SELECT interval '1' year to month
--# describe
SELECT interval '1-2' year to month
--# describe
SELECT interval '1 2' day to hour
--# describe
SELECT interval '1 2:03' day to hour
--# describe
SELECT interval '1 2:03:04' day to hour
--# describe
SELECT interval '1 2' day to minute
--# describe
SELECT interval '1 2:03' day to minute
--# describe
SELECT interval '1 2:03:04' day to minute
--# describe
SELECT interval '1 2' day to second
--# describe
SELECT interval '1 2:03' day to second
--# describe
SELECT interval '1 2:03:04' day to second
--# describe
SELECT interval '1 2' hour to minute
--# describe
SELECT interval '1 2:03' hour to minute
--# describe
SELECT interval '1 2:03:04' hour to minute
--# describe
SELECT interval '1 2' hour to second
--# describe
SELECT interval '1 2:03' hour to second
--# describe
SELECT interval '1 2:03:04' hour to second
--# describe
SELECT interval '1 2' minute to second
--# describe
SELECT interval '1 2:03' minute to second
--# describe
SELECT interval '1 2:03:04' minute to second
--# describe
SELECT interval '1 +2:03' minute to second
--# describe
SELECT interval '1 +2:03:04' minute to second
--# describe
SELECT interval '1 -2:03' minute to second
--# describe
SELECT interval '1 -2:03:04' minute to second
--# describe
SELECT interval '123 11' day to hour
--# describe
SELECT interval '123 11' day
--# describe
SELECT interval '123 11'
--# describe
SELECT interval '123 2:03 -2:04'
--# describe
SELECT interval(0) '1 day 01:23:45.6789'
--# describe
SELECT interval(2) '1 day 01:23:45.6789'
--# describe
SELECT interval '12:34.5678' minute to second(2)
--# describe
SELECT interval '1.234' second
--# describe
SELECT interval '1.234' second(2)
--# describe
SELECT interval '1 2.345' day to second(2)
--# describe
SELECT interval '1 2:03' day to second(2)
--# describe
SELECT interval '1 2:03.4567' day to second(2)
--# describe
SELECT interval '1 2:03:04.5678' day to second(2)
--# describe
SELECT interval '1 2.345' hour to second(2)
--# describe
SELECT interval '1 2:03.45678' hour to second(2)
--# describe
SELECT interval '1 2:03:04.5678' hour to second(2)
--# describe
SELECT interval '1 2.3456' minute to second(2)
--# describe
SELECT interval '1 2:03.5678' minute to second(2)
--# describe
SELECT interval '1 2:03:04.5678' minute to second(2)
--# describe
SELECT interval '2562047788:00:54.775807' second(2)
--# describe
SELECT interval '-2562047788:00:54.775807' second(2)
--# describe
SELECT f1, f1::INTERVAL DAY TO MINUTE AS "minutes",
  (f1 + INTERVAL '1 month')::INTERVAL MONTH::INTERVAL YEAR AS "years"
  FROM interval_tbl
--# describe
SELECT  interval '0'                       AS "zero",
        interval '1-2' year to month       AS "year-month",
        interval '1 2:03:04' day to second AS "day-time",
        - interval '1-2'                   AS "negative year-month",
        - interval '1 2:03:04'             AS "negative day-time"
--# describe
SELECT  interval '+1 -1:00:00',
        interval '-1 +1:00:00',
        interval '+1-2 -3 +4:05:06.789',
        interval '-1-2 +3 -4:05:06.789'
--# describe
SELECT  interval '-23 hours 45 min 12.34 sec',
        interval '-1 day 23 hours 45 min 12.34 sec',
        interval '-1 year 2 months 1 day 23 hours 45 min 12.34 sec',
        interval '-1 year 2 months 1 day 23 hours 45 min +12.34 sec'
--# describe
SELECT  interval '1 day -1 hours',
        interval '-1 days +1 hours',
        interval '1 years 2 months -3 days 4 hours 5 minutes 6.789 seconds',
        - interval '1 years 2 months -3 days 4 hours 5 minutes 6.789 seconds'
--# describe
SELECT  interval '-23 hours 45 min 12.34 sec',
        interval '-1 day 23 hours 45 min 12.34 sec',
        interval '-1 year 2 months 1 day 23 hours 45 min 12.34 sec',
        interval '-1 year 2 months 1 day 23 hours 45 min +12.34 sec'
--# describe
SELECT  interval ''
--# describe
select  interval '0'                                AS "zero",
        interval '1-2'                              AS "a year 2 months",
        interval '1 2:03:04'                        AS "a bit over a day",
        interval '2:03:04.45679'                    AS "a bit over 2 hours",
        (interval '1-2' + interval '3 4:05:06.7')   AS "all fields",
        (interval '1-2' - interval '3 4:05:06.7')   AS "mixed sign",
        (- interval '1-2' + interval '3 4:05:06.7') AS "negative"
--# describe
select  interval 'P0Y'                    AS "zero",
        interval 'P1Y2M'                  AS "a year 2 months",
        interval 'P1W'                    AS "a week",
        interval 'P1DT2H3M4S'             AS "a bit over a day",
        interval 'P1Y2M3DT4H5M6.7S'       AS "all fields",
        interval 'P-1Y-2M-3DT-4H-5M-6.7S' AS "negative",
        interval 'PT-0.1S'                AS "fractional second"
--# describe
select  interval 'P00021015T103020'       AS "ISO8601 Basic Format",
        interval 'P0002-10-15T10:30:20'   AS "ISO8601 Extended Format"
--# describe
select  interval 'P0002'                  AS "year only",
        interval 'P0002-10'               AS "year month",
        interval 'P0002-10-15'            AS "year month day",
        interval 'P0002T1S'               AS "year only plus time",
        interval 'P0002-10T1S'            AS "year month plus time",
        interval 'P0002-10-15T1S'         AS "year month day plus time",
        interval 'PT10'                   AS "hour only",
        interval 'PT10:30'                AS "hour minute"
--# describe
select interval 'P1Y0M3DT4H5M6S'
--# describe
select interval 'P1.0Y0M3DT4H5M6S'
--# describe
select interval 'P1.1Y0M3DT4H5M6S'
--# describe
select interval 'P1.Y0M3DT4H5M6S'
--# describe
select interval 'P.1Y0M3DT4H5M6S'
--# describe
select interval 'P10.5e4Y'
--# describe
select interval 'P.Y0M3DT4H5M6S'
--# describe
select interval '-10 mons -3 days +03:55:06.70'
--# describe
select interval '1 year 2 mons 3 days 04:05:06.699999'
--# describe
select interval '0:0:0.7', interval '@ 0.70 secs', interval '0.7 seconds'
--# describe
select interval '2562047788.01521550194 hours'
--# describe
select interval '-2562047788.01521550222 hours'
--# describe
select interval '153722867280.912930117 minutes'
--# describe
select interval '-153722867280.912930133 minutes'
--# describe
select interval '9223372036854.775807 seconds'
--# describe
select interval '-9223372036854.775808 seconds'
--# describe
select interval '9223372036854775.807 milliseconds'
--# describe
select interval '-9223372036854775.808 milliseconds'
--# describe
select interval '9223372036854775807 microseconds'
--# describe
select interval '-9223372036854775808 microseconds'
--# describe
select interval 'PT2562047788H54.775807S'
--# describe
select interval 'PT-2562047788H-54.775808S'
--# describe
select interval 'PT2562047788:00:54.775807'
--# describe
select interval 'PT2562047788.0152155019444'
--# describe
select interval 'PT-2562047788.0152155022222'
--# describe
select interval '2147483648 years'
--# describe
select interval '-2147483649 years'
--# describe
select interval '2147483648 months'
--# describe
select interval '-2147483649 months'
--# describe
select interval '2147483648 days'
--# describe
select interval '-2147483649 days'
--# describe
select interval '2562047789 hours'
--# describe
select interval '-2562047789 hours'
--# describe
select interval '153722867281 minutes'
--# describe
select interval '-153722867281 minutes'
--# describe
select interval '9223372036855 seconds'
--# describe
select interval '-9223372036855 seconds'
--# describe
select interval '9223372036854777 millisecond'
--# describe
select interval '-9223372036854777 millisecond'
--# describe
select interval '9223372036854775808 microsecond'
--# describe
select interval '-9223372036854775809 microsecond'
--# describe
select interval 'P2147483648'
--# describe
select interval 'P-2147483649'
--# describe
select interval 'P1-2147483647-2147483647'
--# describe
select interval 'PT2562047789'
--# describe
select interval 'PT-2562047789'
--# describe
select interval '2147483647 weeks'
--# describe
select interval '-2147483648 weeks'
--# describe
select interval '2147483647 decades'
--# describe
select interval '-2147483648 decades'
--# describe
select interval '2147483647 centuries'
--# describe
select interval '-2147483648 centuries'
--# describe
select interval '2147483647 millennium'
--# describe
select interval '-2147483648 millennium'
--# describe
select interval '1 week 2147483647 days'
--# describe
select interval '-1 week -2147483648 days'
--# describe
select interval '2147483647 days 1 week'
--# describe
select interval '-2147483648 days -1 week'
--# describe
select interval 'P1W2147483647D'
--# describe
select interval 'P-1W-2147483648D'
--# describe
select interval 'P2147483647D1W'
--# describe
select interval 'P-2147483648D-1W'
--# describe
select interval '1 decade 2147483647 years'
--# describe
select interval '1 century 2147483647 years'
--# describe
select interval '1 millennium 2147483647 years'
--# describe
select interval '-1 decade -2147483648 years'
--# describe
select interval '-1 century -2147483648 years'
--# describe
select interval '-1 millennium -2147483648 years'
--# describe
select interval '2147483647 years 1 decade'
--# describe
select interval '2147483647 years 1 century'
--# describe
select interval '2147483647 years 1 millennium'
--# describe
select interval '-2147483648 years -1 decade'
--# describe
select interval '-2147483648 years -1 century'
--# describe
select interval '-2147483648 years -1 millennium'
--# describe
select interval '0.1 millennium 2147483647 months'
--# describe
select interval '0.1 centuries 2147483647 months'
--# describe
select interval '0.1 decades 2147483647 months'
--# describe
select interval '0.1 yrs 2147483647 months'
--# describe
select interval '-0.1 millennium -2147483648 months'
--# describe
select interval '-0.1 centuries -2147483648 months'
--# describe
select interval '-0.1 decades -2147483648 months'
--# describe
select interval '-0.1 yrs -2147483648 months'
--# describe
select interval '2147483647 months 0.1 millennium'
--# describe
select interval '2147483647 months 0.1 centuries'
--# describe
select interval '2147483647 months 0.1 decades'
--# describe
select interval '2147483647 months 0.1 yrs'
--# describe
select interval '-2147483648 months -0.1 millennium'
--# describe
select interval '-2147483648 months -0.1 centuries'
--# describe
select interval '-2147483648 months -0.1 decades'
--# describe
select interval '-2147483648 months -0.1 yrs'
--# describe
select interval '0.1 months 2147483647 days'
--# describe
select interval '-0.1 months -2147483648 days'
--# describe
select interval '2147483647 days 0.1 months'
--# describe
select interval '-2147483648 days -0.1 months'
--# describe
select interval '0.5 weeks 2147483647 days'
--# describe
select interval '-0.5 weeks -2147483648 days'
--# describe
select interval '2147483647 days 0.5 weeks'
--# describe
select interval '-2147483648 days -0.5 weeks'
--# describe
select interval '0.01 months 9223372036854775807 microseconds'
--# describe
select interval '-0.01 months -9223372036854775808 microseconds'
--# describe
select interval '9223372036854775807 microseconds 0.01 months'
--# describe
select interval '-9223372036854775808 microseconds -0.01 months'
--# describe
select interval '0.1 weeks 9223372036854775807 microseconds'
--# describe
select interval '-0.1 weeks -9223372036854775808 microseconds'
--# describe
select interval '9223372036854775807 microseconds 0.1 weeks'
--# describe
select interval '-9223372036854775808 microseconds -0.1 weeks'
--# describe
select interval '0.1 days 9223372036854775807 microseconds'
--# describe
select interval '-0.1 days -9223372036854775808 microseconds'
--# describe
select interval '9223372036854775807 microseconds 0.1 days'
--# describe
select interval '-9223372036854775808 microseconds -0.1 days'
--# describe
select interval 'P0.1Y2147483647M'
--# describe
select interval 'P-0.1Y-2147483648M'
--# describe
select interval 'P2147483647M0.1Y'
--# describe
select interval 'P-2147483648M-0.1Y'
--# describe
select interval 'P0.1M2147483647D'
--# describe
select interval 'P-0.1M-2147483648D'
--# describe
select interval 'P2147483647D0.1M'
--# describe
select interval 'P-2147483648D-0.1M'
--# describe
select interval 'P0.5W2147483647D'
--# describe
select interval 'P-0.5W-2147483648D'
--# describe
select interval 'P2147483647D0.5W'
--# describe
select interval 'P-2147483648D-0.5W'
--# describe
select interval 'P0.01MT2562047788H54.775807S'
--# describe
select interval 'P-0.01MT-2562047788H-54.775808S'
--# describe
select interval 'P0.1DT2562047788H54.775807S'
--# describe
select interval 'P-0.1DT-2562047788H-54.775808S'
--# describe
select interval 'PT2562047788.1H54.775807S'
--# describe
select interval 'PT-2562047788.1H-54.775808S'
--# describe
select interval 'PT2562047788H0.1M54.775807S'
--# describe
select interval 'PT-2562047788H-0.1M-54.775808S'
--# describe
select interval 'P0.1-2147483647-00'
--# describe
select interval 'P00-0.1-2147483647'
--# describe
select interval 'P00-0.01-00T2562047788:00:54.775807'
--# describe
select interval 'P00-00-0.1T2562047788:00:54.775807'
--# describe
select interval 'PT2562047788.1:00:54.775807'
--# describe
select interval 'PT2562047788:01.:54.775807'
--# describe
select interval '0.1 2562047788:0:54.775807'
--# describe
select interval '0.1 2562047788:0:54.775808 ago'
--# describe
select interval '2562047788.1:0:54.775807'
--# describe
select interval '2562047788.1:0:54.775808 ago'
--# describe
select interval '2562047788:0.1:54.775807'
--# describe
select interval '2562047788:0.1:54.775808 ago'
--# describe
select interval '-2147483648 months ago'
--# describe
select interval '-2147483648 days ago'
--# describe
select interval '-9223372036854775808 microseconds ago'
--# describe
select interval '-2147483648 months -2147483648 days -9223372036854775808 microseconds ago'
--# describe
select make_interval(years := 178956971)
--# describe
select make_interval(years := -178956971)
--# describe
select make_interval(years := 1, months := 2147483647)
--# describe
select make_interval(years := -1, months := -2147483648)
--# describe
select make_interval(weeks := 306783379)
--# describe
select make_interval(weeks := -306783379)
--# describe
select make_interval(weeks := 1, days := 2147483647)
--# describe
select make_interval(weeks := -1, days := -2147483648)
--# describe
select make_interval(secs := 1e308)
--# describe
select make_interval(secs := 1e18)
--# describe
select make_interval(secs := -1e18)
--# describe
select make_interval(mins := 1, secs := 9223372036800.0)
--# describe
select make_interval(mins := -1, secs := -9223372036800.0)
--# describe
select interval '-2147483647 months -2147483648 days -9223372036854775808 us'
--# describe
select interval '-2147483647 months -2147483648 days -9223372036854775808 us'
--# describe
select interval '-2147483647 months -2147483648 days -9223372036854775808 us'
--# describe
select interval '-2147483647 months -2147483648 days -9223372036854775808 us'
--# describe
select '30 days'::interval = '1 month'::interval as t
--# describe
select interval_hash('30 days'::interval) = interval_hash('1 month'::interval) as t
--# describe
select make_interval(years := 2)
--# describe
select make_interval(years := 1, months := 6)
--# describe
select make_interval(years := 1, months := -1, weeks := 5, days := -7, hours := 25, mins := -180)
--# describe
select make_interval() = make_interval(years := 0, months := 0, weeks := 0, days := 0, mins := 0, secs := 0.0)
--# describe
select make_interval(hours := -2, mins := -10, secs := -25.3)
--# describe
select make_interval(years := 'inf'::float::int)
--# describe
select make_interval(months := 'NaN'::float::int)
--# describe
select make_interval(secs := 'inf')
--# describe
select make_interval(secs := 'NaN')
--# describe
select make_interval(secs := 7e12)
--# describe
SELECT f1,
    EXTRACT(MICROSECOND FROM f1) AS MICROSECOND,
    EXTRACT(MILLISECOND FROM f1) AS MILLISECOND,
    EXTRACT(SECOND FROM f1) AS SECOND,
    EXTRACT(MINUTE FROM f1) AS MINUTE,
    EXTRACT(HOUR FROM f1) AS HOUR,
    EXTRACT(DAY FROM f1) AS DAY,
    EXTRACT(MONTH FROM f1) AS MONTH,
    EXTRACT(QUARTER FROM f1) AS QUARTER,
    EXTRACT(YEAR FROM f1) AS YEAR,
    EXTRACT(DECADE FROM f1) AS DECADE,
    EXTRACT(CENTURY FROM f1) AS CENTURY,
    EXTRACT(MILLENNIUM FROM f1) AS MILLENNIUM,
    EXTRACT(EPOCH FROM f1) AS EPOCH
    FROM INTERVAL_TBL
--# describe
SELECT EXTRACT(FORTNIGHT FROM INTERVAL '2 days')
--# describe
SELECT EXTRACT(TIMEZONE FROM INTERVAL '2 days')
--# describe
SELECT EXTRACT(DECADE FROM INTERVAL '100 y')
--# describe
SELECT EXTRACT(DECADE FROM INTERVAL '99 y')
--# describe
SELECT EXTRACT(DECADE FROM INTERVAL '-99 y')
--# describe
SELECT EXTRACT(DECADE FROM INTERVAL '-100 y')
--# describe
SELECT EXTRACT(CENTURY FROM INTERVAL '100 y')
--# describe
SELECT EXTRACT(CENTURY FROM INTERVAL '99 y')
--# describe
SELECT EXTRACT(CENTURY FROM INTERVAL '-99 y')
--# describe
SELECT EXTRACT(CENTURY FROM INTERVAL '-100 y')
--# describe
SELECT f1,
    date_part('microsecond', f1) AS microsecond,
    date_part('millisecond', f1) AS millisecond,
    date_part('second', f1) AS second,
    date_part('epoch', f1) AS epoch
    FROM INTERVAL_TBL
--# describe
SELECT extract(epoch from interval '1000000000 days')
--# describe
SELECT interval '-2147483648 months -2147483648 days -9223372036854775807 us'
--# describe
SELECT interval '2147483647 months 2147483647 days 9223372036854775806 us'
--# describe
SELECT interval '-2147483648 months -2147483648 days -9223372036854775808 us'
--# describe
SELECT interval '2147483647 months 2147483647 days 9223372036854775807 us'
--# describe
INSERT INTO INFINITE_INTERVAL_TBL VALUES ('infinity'), ('-infinity'), ('1 year 2 days 3 hours')
--# describe
SELECT i, isfinite(i) FROM INFINITE_INTERVAL_TBL
--# describe
SELECT interval '2147483646 months 2147483646 days 9223372036854775806 us' + interval '1 month 1 day 1 us'
--# describe
SELECT interval '-2147483647 months -2147483647 days -9223372036854775807 us' + interval '-1 month -1 day -1 us'
--# describe
SELECT interval '2147483646 months 2147483646 days 9223372036854775806 us' - interval '-1 month -1 day -1 us'
--# describe
SELECT interval '-2147483647 months -2147483647 days -9223372036854775807 us' - interval '1 month 1 day 1 us'
--# describe
SELECT time '11:27:42' + interval 'infinity'
--# describe
SELECT time '11:27:42' + interval '-infinity'
--# describe
SELECT time '11:27:42' - interval 'infinity'
--# describe
SELECT time '11:27:42' - interval '-infinity'
--# describe
SELECT timetz '11:27:42' + interval 'infinity'
--# describe
SELECT timetz '11:27:42' + interval '-infinity'
--# describe
SELECT timetz '11:27:42' - interval 'infinity'
--# describe
SELECT timetz '11:27:42' - interval '-infinity'
--# describe
SELECT lhst.i lhs,
    rhst.i rhs,
    lhst.i < rhst.i AS lt,
    lhst.i <= rhst.i AS le,
    lhst.i = rhst.i AS eq,
    lhst.i > rhst.i AS gt,
    lhst.i >= rhst.i AS ge,
    lhst.i <> rhst.i AS ne
    FROM INFINITE_INTERVAL_TBL lhst CROSS JOIN INFINITE_INTERVAL_TBL rhst
    WHERE NOT isfinite(lhst.i)
--# describe
SELECT i AS interval,
    -i AS um,
    i * 2.0 AS mul,
    i * -2.0 AS mul_neg,
    i * 'infinity' AS mul_inf,
    i * '-infinity' AS mul_inf_neg,
    i / 3.0 AS div,
    i / -3.0 AS div_neg
    FROM INFINITE_INTERVAL_TBL
    WHERE NOT isfinite(i)
--# describe
SELECT -interval '-2147483647 months -2147483647 days -9223372036854775807 us'
--# describe
SELECT interval 'infinity' * 'nan'
--# describe
SELECT interval '-infinity' * 'nan'
--# describe
SELECT interval '-1073741824 months -1073741824 days -4611686018427387904 us' * 2
--# describe
SELECT interval 'infinity' * 0
--# describe
SELECT interval '-infinity' * 0
--# describe
SELECT interval '0 days' * 'infinity'::float
--# describe
SELECT interval '0 days' * '-infinity'::float
--# describe
SELECT interval '5 days' * 'infinity'::float
--# describe
SELECT interval '5 days' * '-infinity'::float
--# describe
SELECT interval 'infinity' / 'infinity'
--# describe
SELECT interval 'infinity' / '-infinity'
--# describe
SELECT interval 'infinity' / 'nan'
--# describe
SELECT interval '-infinity' / 'infinity'
--# describe
SELECT interval '-infinity' / '-infinity'
--# describe
SELECT interval '-infinity' / 'nan'
--# describe
SELECT interval '-1073741824 months -1073741824 days -4611686018427387904 us' / 0.5
--# describe
SELECT date_bin('infinity', timestamp '2001-02-16 20:38:40', timestamp '2001-02-16 20:05:00')
--# describe
SELECT date_bin('-infinity', timestamp '2001-02-16 20:38:40', timestamp '2001-02-16 20:05:00')
--# describe
SELECT i AS interval, date_trunc('hour', i)
    FROM INFINITE_INTERVAL_TBL
    WHERE NOT isfinite(i)
--# describe
SELECT i AS interval, justify_days(i), justify_hours(i), justify_interval(i)
    FROM INFINITE_INTERVAL_TBL
    WHERE NOT isfinite(i)
--# describe
SELECT timezone('infinity'::interval, '1995-08-06 12:12:12'::timestamp)
--# describe
SELECT timezone('-infinity'::interval, '1995-08-06 12:12:12'::timestamp)
--# describe
SELECT timezone('infinity'::interval, '1995-08-06 12:12:12'::timestamptz)
--# describe
SELECT timezone('-infinity'::interval, '1995-08-06 12:12:12'::timestamptz)
--# describe
SELECT timezone('infinity'::interval, '12:12:12'::time)
--# describe
SELECT timezone('-infinity'::interval, '12:12:12'::time)
--# describe
SELECT timezone('infinity'::interval, '12:12:12'::timetz)
--# describe
SELECT timezone('-infinity'::interval, '12:12:12'::timetz)
--# describe
SELECT 'infinity'::interval::time
--# describe
SELECT '-infinity'::interval::time
--# describe
SELECT to_char('infinity'::interval, 'YYYY')
--# describe
SELECT to_char('-infinity'::interval, 'YYYY')
--# describe
SELECT INTERVAL '42 days 2 seconds ago ago'
--# describe
SELECT INTERVAL '2 minutes ago 5 days'
--# describe
SELECT INTERVAL 'hour 5 months'
--# describe
SELECT INTERVAL '1 year months days 5 hours'
--# describe
SELECT INTERVAL 'now'
--# describe
SELECT INTERVAL 'today'
--# describe
SELECT INTERVAL 'tomorrow'
--# describe
SELECT INTERVAL 'allballs'
--# describe
SELECT INTERVAL 'epoch'
--# describe
SELECT INTERVAL 'yesterday'
--# describe
SELECT INTERVAL 'infinity years'
--# describe
SELECT INTERVAL 'infinity ago'
--# describe
SELECT INTERVAL '+infinity -infinity'

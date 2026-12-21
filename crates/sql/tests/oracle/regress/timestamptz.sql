-- Ported from PostgreSQL 17 src/test/regress/sql/timestamptz.sql (PostgreSQL
-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then
-- each query statement, described; 110 left out that fail in Postgres
-- only for an object of the suite not ported.
CREATE TABLE CHAR_TBL(f1 char(4));
CREATE TABLE FLOAT8_TBL(f1 float8);
CREATE TABLE INT2_TBL(f1 int2);
CREATE TABLE INT4_TBL(f1 int4);
CREATE TABLE INT8_TBL(q1 int8, q2 int8);
CREATE TABLE TEXT_TBL (f1 text);
CREATE TABLE VARCHAR_TBL(f1 varchar(4));
CREATE TABLE TIMESTAMPTZ_TST (a int , b timestamptz);
create temp table tmptz (f1 timestamptz primary key);
--# describe
SELECT pg_sleep(0.1)
--# describe
SELECT pg_sleep(0.1)
--# describe
SELECT pg_sleep(0.1)
--# describe
SELECT timestamptz 'infinity' = timestamptz '+infinity' AS t
--# describe
SELECT '19970210 173201' AT TIME ZONE 'America/New_York'
--# describe
SELECT '19970710 173201' AT TIME ZONE 'America/New_York'
--# describe
SELECT '19970710 173201' AT TIME ZONE 'America/Does_not_exist'
--# describe
SELECT '20500710 173201 Europe/Helsinki'::timestamptz
--# describe
SELECT '20500110 173201 Europe/Helsinki'::timestamptz
--# describe
SELECT '205000-07-10 17:32:01 Europe/Helsinki'::timestamptz
--# describe
SELECT '205000-01-10 17:32:01 Europe/Helsinki'::timestamptz
--# describe
SELECT pg_input_is_valid('now', 'timestamptz')
--# describe
SELECT pg_input_is_valid('garbage', 'timestamptz')
--# describe
SELECT pg_input_is_valid('2001-01-01 00:00 Nehwon/Lankhmar', 'timestamptz')
--# describe
SELECT * FROM pg_input_error_info('garbage', 'timestamptz')
--# describe
SELECT * FROM pg_input_error_info('2001-01-01 00:00 Nehwon/Lankhmar', 'timestamptz')
--# describe
SELECT 'Wed Jul 11 10:51:14 America/New_York 2001'::timestamptz
--# describe
SELECT 'Wed Jul 11 10:51:14 GMT-4 2001'::timestamptz
--# describe
SELECT 'Wed Jul 11 10:51:14 GMT+4 2001'::timestamptz
--# describe
SELECT 'Wed Jul 11 10:51:14 PST-03:00 2001'::timestamptz
--# describe
SELECT 'Wed Jul 11 10:51:14 PST+03:00 2001'::timestamptz
--# describe
SELECT '4714-11-24 00:00:00+00 BC'::timestamptz
--# describe
SELECT '4714-11-23 16:00:00-08 BC'::timestamptz
--# describe
SELECT 'Sun Nov 23 16:00:00 4714 PST BC'::timestamptz
--# describe
SELECT '4714-11-23 23:59:59+00 BC'::timestamptz
--# describe
SELECT '294276-12-31 23:59:59+00'::timestamptz
--# describe
SELECT '294276-12-31 15:59:59-08'::timestamptz
--# describe
SELECT '294277-01-01 00:00:00+00'::timestamptz
--# describe
SELECT '294277-12-31 16:00:00-08'::timestamptz
--# describe
SELECT date_trunc( 'week', timestamp with time zone '2004-02-29 15:44:17.71393' ) AS week_trunc
--# describe
SELECT date_trunc('day', timestamp with time zone '2001-02-16 20:38:40+00', 'Australia/Sydney') as sydney_trunc
--# describe
SELECT date_trunc('day', timestamp with time zone '2001-02-16 20:38:40+00', 'GMT') as gmt_trunc
--# describe
SELECT date_trunc('day', timestamp with time zone '2001-02-16 20:38:40+00', 'VET') as vet_trunc
--# describe
SELECT
  str,
  interval,
  date_trunc(str, ts, 'Australia/Sydney') = date_bin(interval::interval, ts, timestamp with time zone '2001-01-01+11') AS equal
FROM (
  VALUES
  ('day', '1 d'),
  ('hour', '1 h'),
  ('minute', '1 m'),
  ('second', '1 s'),
  ('millisecond', '1 ms'),
  ('microsecond', '1 us')
) intervals (str, interval),
(VALUES (timestamptz '2020-02-29 15:44:17.71393+00')) ts (ts)
--# describe
SELECT
  interval,
  ts,
  origin,
  date_bin(interval::interval, ts, origin)
FROM (
  VALUES
  ('15 days'),
  ('2 hours'),
  ('1 hour 30 minutes'),
  ('15 minutes'),
  ('10 seconds'),
  ('100 milliseconds'),
  ('250 microseconds')
) intervals (interval),
(VALUES (timestamptz '2020-02-11 15:44:17.71393')) ts (ts),
(VALUES (timestamptz '2001-01-01')) origin (origin)
--# describe
SELECT date_bin('5 min'::interval, timestamptz '2020-02-01 01:01:01+00', timestamptz '2020-02-01 00:02:30+00')
--# describe
SELECT date_bin('30 minutes'::interval, timestamptz '2024-02-01 15:00:00', timestamptz '2024-02-01 17:00:00')
--# describe
SELECT date_bin('5 months'::interval, timestamp with time zone '2020-02-01 01:01:01+00', timestamp with time zone '2001-01-01+00')
--# describe
SELECT date_bin('5 years'::interval,  timestamp with time zone '2020-02-01 01:01:01+00', timestamp with time zone '2001-01-01+00')
--# describe
SELECT date_bin('0 days'::interval, timestamp with time zone '1970-01-01 01:00:00+00' , timestamp with time zone '1970-01-01 00:00:00+00')
--# describe
SELECT date_bin('-2 days'::interval, timestamp with time zone '1970-01-01 01:00:00+00' , timestamp with time zone '1970-01-01 00:00:00+00')
--# describe
select date_bin('15 minutes'::interval, timestamptz '294276-12-30', timestamptz '4000-12-20 BC')
--# describe
select date_bin('200000000 days'::interval, '2024-02-01'::timestamptz, '2024-01-01'::timestamptz)
--# describe
select date_bin('365000 days'::interval, '4400-01-01 BC'::timestamptz, '4000-01-01 BC'::timestamptz)
--# describe
SELECT date_part('epoch', '294270-01-01 00:00:00+00'::timestamptz)
--# describe
SELECT extract(epoch from '294270-01-01 00:00:00+00'::timestamptz)
--# describe
SELECT extract(epoch from '5000-01-01 00:00:00+00'::timestamptz)
--# describe
SELECT timestamptz '294276-12-31 23:59:59 UTC' - timestamptz '1999-12-23 19:59:04.224193 UTC' AS ok
--# describe
SELECT timestamptz '294276-12-31 23:59:59 UTC' - timestamptz '1999-12-23 19:59:04.224192 UTC' AS overflows
--# describe
SELECT to_char(d, 'FF1 FF2 FF3 FF4 FF5 FF6  ff1 ff2 ff3 ff4 ff5 ff6  MS US')
   FROM (VALUES
       ('2018-11-02 12:34:56'::timestamptz),
       ('2018-11-02 12:34:56.78'),
       ('2018-11-02 12:34:56.78901'),
       ('2018-11-02 12:34:56.78901234')
   ) d(d)
--# describe
INSERT INTO TIMESTAMPTZ_TST VALUES(1, 'Sat Mar 12 23:58:48 1000 IST')
--# describe
INSERT INTO TIMESTAMPTZ_TST VALUES(2, 'Sat Mar 12 23:58:48 10000 IST')
--# describe
INSERT INTO TIMESTAMPTZ_TST VALUES(3, 'Sat Mar 12 23:58:48 100000 IST')
--# describe
INSERT INTO TIMESTAMPTZ_TST VALUES(3, '10000 Mar 12 23:58:48 IST')
--# describe
INSERT INTO TIMESTAMPTZ_TST VALUES(4, '100000312 23:58:48 IST')
--# describe
INSERT INTO TIMESTAMPTZ_TST VALUES(4, '1000000312 23:58:48 IST')
--# describe
SELECT * FROM TIMESTAMPTZ_TST ORDER BY a
--# describe
SELECT make_timestamptz(1973, 07, 15, 08, 15, 55.33)
--# describe
SELECT make_timestamptz(1973, 07, 15, 08, 15, 55.33, '+2')
--# describe
SELECT make_timestamptz(1973, 07, 15, 08, 15, 55.33, '-2')
--# describe
SELECT make_timestamptz(1973, 07, 15, 08, 15, 55.33, '2')
--# describe
SELECT make_timestamptz(2014, 12, 10, 10, 10, 10, '+16')
--# describe
SELECT make_timestamptz(2014, 12, 10, 10, 10, 10, '-16')
--# describe
SELECT make_timestamptz(1973, 07, 15, 08, 15, 55.33, '+2') = '1973-07-15 08:15:55.33+02'::timestamptz
--# describe
SELECT make_timestamptz(2014, 12, 10, 0, 0, 0, 'Europe/Prague') = timestamptz '2014-12-10 00:00:00 Europe/Prague'
--# describe
SELECT make_timestamptz(2014, 12, 10, 0, 0, 0, 'Europe/Prague') AT TIME ZONE 'UTC'
--# describe
SELECT make_timestamptz(1881, 12, 10, 0, 0, 0, 'Asia/Singapore') AT TIME ZONE 'UTC'
--# describe
SELECT make_timestamptz(1881, 12, 10, 0, 0, 0, 'Pacific/Honolulu') AT TIME ZONE 'UTC'
--# describe
SELECT make_timestamptz(1881, 12, 10, 0, 0, 0, 'Europe/Paris') AT TIME ZONE 'UTC'
--# describe
SELECT make_timestamptz(1910, 12, 24, 0, 0, 0, 'Nehwon/Lankhmar')
--# describe
SELECT make_timestamptz(2008, 12, 10, 10, 10, 10, 'EST')
--# describe
SELECT make_timestamptz(2008, 12, 10, 10, 10, 10, 'EDT')
--# describe
SELECT make_timestamptz(2014, 12, 10, 10, 10, 10, 'FOO8BAR')
--# describe
SELECT make_timestamptz(2014, 12, 10, 10, 10, 10, 'PST8PDT,M3.2.0,M11.1.0')
--# describe
select * from generate_series('2020-01-01 00:00'::timestamptz,
                              '2020-01-02 03:00'::timestamptz,
                              '1 hour'::interval)
--# describe
select generate_series('2022-01-01 00:00'::timestamptz,
                       'infinity'::timestamptz,
                       '1 month'::interval) limit 10
--# describe
select * from generate_series('2020-01-01 00:00'::timestamptz,
                              '2020-01-02 03:00'::timestamptz,
                              '0 hour'::interval)
--# describe
select generate_series(timestamptz '1995-08-06 12:12:12', timestamptz '1996-08-06 12:12:12', interval 'infinity')
--# describe
select generate_series(timestamptz '1995-08-06 12:12:12', timestamptz '1996-08-06 12:12:12', interval '-infinity')
--# describe
SELECT date_add('2022-10-30 00:00:00+01'::timestamptz,
                '1 day'::interval)
--# describe
SELECT date_add('2021-10-31 00:00:00+02'::timestamptz,
                '1 day'::interval,
                'Europe/Warsaw')
--# describe
SELECT date_subtract('2022-10-30 00:00:00+01'::timestamptz,
                     '1 day'::interval)
--# describe
SELECT date_subtract('2021-10-31 00:00:00+02'::timestamptz,
                     '1 day'::interval,
                     'Europe/Warsaw')
--# describe
SELECT * FROM generate_series('2021-12-31 23:00:00+00'::timestamptz,
                              '2020-12-31 23:00:00+00'::timestamptz,
                              '-1 month'::interval,
                              'Europe/Warsaw')
--# describe
SELECT '2011-03-27 00:00:00 Europe/Moscow'::timestamptz
--# describe
SELECT '2011-03-27 01:00:00 Europe/Moscow'::timestamptz
--# describe
SELECT '2011-03-27 01:59:59 Europe/Moscow'::timestamptz
--# describe
SELECT '2011-03-27 02:00:00 Europe/Moscow'::timestamptz
--# describe
SELECT '2011-03-27 02:00:01 Europe/Moscow'::timestamptz
--# describe
SELECT '2011-03-27 02:59:59 Europe/Moscow'::timestamptz
--# describe
SELECT '2011-03-27 03:00:00 Europe/Moscow'::timestamptz
--# describe
SELECT '2011-03-27 03:00:01 Europe/Moscow'::timestamptz
--# describe
SELECT '2011-03-27 04:00:00 Europe/Moscow'::timestamptz
--# describe
SELECT '2011-03-27 00:00:00 MSK'::timestamptz
--# describe
SELECT '2011-03-27 01:00:00 MSK'::timestamptz
--# describe
SELECT '2011-03-27 01:59:59 MSK'::timestamptz
--# describe
SELECT '2011-03-27 02:00:00 MSK'::timestamptz
--# describe
SELECT '2011-03-27 02:00:01 MSK'::timestamptz
--# describe
SELECT '2011-03-27 02:59:59 MSK'::timestamptz
--# describe
SELECT '2011-03-27 03:00:00 MSK'::timestamptz
--# describe
SELECT '2011-03-27 03:00:01 MSK'::timestamptz
--# describe
SELECT '2011-03-27 04:00:00 MSK'::timestamptz
--# describe
SELECT '2014-10-26 00:00:00 Europe/Moscow'::timestamptz
--# describe
SELECT '2014-10-26 00:59:59 Europe/Moscow'::timestamptz
--# describe
SELECT '2014-10-26 01:00:00 Europe/Moscow'::timestamptz
--# describe
SELECT '2014-10-26 01:00:01 Europe/Moscow'::timestamptz
--# describe
SELECT '2014-10-26 02:00:00 Europe/Moscow'::timestamptz
--# describe
SELECT '2014-10-26 00:00:00 MSK'::timestamptz
--# describe
SELECT '2014-10-26 00:59:59 MSK'::timestamptz
--# describe
SELECT '2014-10-26 01:00:00 MSK'::timestamptz
--# describe
SELECT '2014-10-26 01:00:01 MSK'::timestamptz
--# describe
SELECT '2014-10-26 02:00:00 MSK'::timestamptz
--# describe
SELECT '2011-03-27 00:00:00'::timestamp AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2011-03-27 01:00:00'::timestamp AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2011-03-27 01:59:59'::timestamp AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2011-03-27 02:00:00'::timestamp AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2011-03-27 02:00:01'::timestamp AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2011-03-27 02:59:59'::timestamp AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2011-03-27 03:00:00'::timestamp AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2011-03-27 03:00:01'::timestamp AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2011-03-27 04:00:00'::timestamp AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2011-03-27 00:00:00'::timestamp AT TIME ZONE 'MSK'
--# describe
SELECT '2011-03-27 01:00:00'::timestamp AT TIME ZONE 'MSK'
--# describe
SELECT '2011-03-27 01:59:59'::timestamp AT TIME ZONE 'MSK'
--# describe
SELECT '2011-03-27 02:00:00'::timestamp AT TIME ZONE 'MSK'
--# describe
SELECT '2011-03-27 02:00:01'::timestamp AT TIME ZONE 'MSK'
--# describe
SELECT '2011-03-27 02:59:59'::timestamp AT TIME ZONE 'MSK'
--# describe
SELECT '2011-03-27 03:00:00'::timestamp AT TIME ZONE 'MSK'
--# describe
SELECT '2011-03-27 03:00:01'::timestamp AT TIME ZONE 'MSK'
--# describe
SELECT '2011-03-27 04:00:00'::timestamp AT TIME ZONE 'MSK'
--# describe
SELECT '2014-10-26 00:00:00'::timestamp AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2014-10-26 00:59:59'::timestamp AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2014-10-26 01:00:00'::timestamp AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2014-10-26 01:00:01'::timestamp AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2014-10-26 02:00:00'::timestamp AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2014-10-26 00:00:00'::timestamp AT TIME ZONE 'MSK'
--# describe
SELECT '2014-10-26 00:59:59'::timestamp AT TIME ZONE 'MSK'
--# describe
SELECT '2014-10-26 01:00:00'::timestamp AT TIME ZONE 'MSK'
--# describe
SELECT '2014-10-26 01:00:01'::timestamp AT TIME ZONE 'MSK'
--# describe
SELECT '2014-10-26 02:00:00'::timestamp AT TIME ZONE 'MSK'
--# describe
SELECT make_timestamptz(2014, 10, 26, 0, 0, 0, 'MSK')
--# describe
SELECT make_timestamptz(2014, 10, 26, 1, 0, 0, 'MSK')
--# describe
SELECT to_timestamp(         0)
--# describe
SELECT to_timestamp( 946684800)
--# describe
SELECT to_timestamp(1262349296.7890123)
--# describe
SELECT to_timestamp(-210866803200)
--# describe
SELECT to_timestamp(' Infinity'::float)
--# describe
SELECT to_timestamp('-Infinity'::float)
--# describe
SELECT to_timestamp('NaN'::float)
--# describe
SELECT '2011-03-26 21:00:00 UTC'::timestamptz
--# describe
SELECT '2011-03-26 22:00:00 UTC'::timestamptz
--# describe
SELECT '2011-03-26 22:59:59 UTC'::timestamptz
--# describe
SELECT '2011-03-26 23:00:00 UTC'::timestamptz
--# describe
SELECT '2011-03-26 23:00:01 UTC'::timestamptz
--# describe
SELECT '2011-03-26 23:59:59 UTC'::timestamptz
--# describe
SELECT '2011-03-27 00:00:00 UTC'::timestamptz
--# describe
SELECT '2014-10-25 21:00:00 UTC'::timestamptz
--# describe
SELECT '2014-10-25 21:59:59 UTC'::timestamptz
--# describe
SELECT '2014-10-25 22:00:00 UTC'::timestamptz
--# describe
SELECT '2014-10-25 22:00:01 UTC'::timestamptz
--# describe
SELECT '2014-10-25 23:00:00 UTC'::timestamptz
--# describe
SELECT '2011-03-26 21:00:00 UTC'::timestamptz AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2011-03-26 22:00:00 UTC'::timestamptz AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2011-03-26 22:59:59 UTC'::timestamptz AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2011-03-26 23:00:00 UTC'::timestamptz AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2011-03-26 23:00:01 UTC'::timestamptz AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2011-03-26 23:59:59 UTC'::timestamptz AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2011-03-27 00:00:00 UTC'::timestamptz AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2014-10-25 21:00:00 UTC'::timestamptz AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2014-10-25 21:59:59 UTC'::timestamptz AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2014-10-25 22:00:00 UTC'::timestamptz AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2014-10-25 22:00:01 UTC'::timestamptz AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2014-10-25 23:00:00 UTC'::timestamptz AT TIME ZONE 'Europe/Moscow'
--# describe
SELECT '2011-03-26 21:00:00 UTC'::timestamptz AT TIME ZONE 'MSK'
--# describe
SELECT '2011-03-26 22:00:00 UTC'::timestamptz AT TIME ZONE 'MSK'
--# describe
SELECT '2011-03-26 22:59:59 UTC'::timestamptz AT TIME ZONE 'MSK'
--# describe
SELECT '2011-03-26 23:00:00 UTC'::timestamptz AT TIME ZONE 'MSK'
--# describe
SELECT '2011-03-26 23:00:01 UTC'::timestamptz AT TIME ZONE 'MSK'
--# describe
SELECT '2011-03-26 23:59:59 UTC'::timestamptz AT TIME ZONE 'MSK'
--# describe
SELECT '2011-03-27 00:00:00 UTC'::timestamptz AT TIME ZONE 'MSK'
--# describe
SELECT '2014-10-25 21:00:00 UTC'::timestamptz AT TIME ZONE 'MSK'
--# describe
SELECT '2014-10-25 21:59:59 UTC'::timestamptz AT TIME ZONE 'MSK'
--# describe
SELECT '2014-10-25 22:00:00 UTC'::timestamptz AT TIME ZONE 'MSK'
--# describe
SELECT '2014-10-25 22:00:01 UTC'::timestamptz AT TIME ZONE 'MSK'
--# describe
SELECT '2014-10-25 23:00:00 UTC'::timestamptz AT TIME ZONE 'MSK'
--# describe
VALUES (CAST('1978-07-07 19:38 America/New_York' AS TIMESTAMP WITH TIME ZONE) AT LOCAL)
--# describe
VALUES (TIMESTAMP '1978-07-07 19:38' AT LOCAL)
--# describe
VALUES (CAST('1978-07-07 19:38 America/New_York' AS TIMESTAMP WITH TIME ZONE) AT LOCAL)
--# describe
VALUES (TIMESTAMP '1978-07-07 19:38' AT LOCAL)
--# describe
SELECT pg_get_viewdef('timestamp_local_view', true)
--# describe
insert into tmptz values ('2017-01-18 00:00+00')
--# describe
select * from tmptz where f1 at time zone 'utc' = '2017-01-18 00:00'
--# describe
SELECT timestamptz 'infinity' - timestamptz 'infinity'
--# describe
SELECT timestamptz 'infinity' - timestamptz '-infinity'
--# describe
SELECT timestamptz '-infinity' - timestamptz 'infinity'
--# describe
SELECT timestamptz '-infinity' - timestamptz '-infinity'
--# describe
SELECT timestamptz 'infinity' - timestamptz '1995-08-06 12:12:12'
--# describe
SELECT timestamptz '-infinity' - timestamptz '1995-08-06 12:12:12'
--# describe
SELECT age(timestamptz 'infinity')
--# describe
SELECT age(timestamptz '-infinity')
--# describe
SELECT age(timestamptz 'infinity', timestamptz 'infinity')
--# describe
SELECT age(timestamptz 'infinity', timestamptz '-infinity')
--# describe
SELECT age(timestamptz '-infinity', timestamptz 'infinity')
--# describe
SELECT age(timestamptz '-infinity', timestamptz '-infinity')

-- Ported from PostgreSQL 17 src/test/regress/sql/timestamp.sql (PostgreSQL
-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then
-- each query statement, described; 106 left out that fail in Postgres
-- only for an object of the suite not ported.
CREATE TABLE CHAR_TBL(f1 char(4));
CREATE TABLE FLOAT8_TBL(f1 float8);
CREATE TABLE INT2_TBL(f1 int2);
CREATE TABLE INT4_TBL(f1 int4);
CREATE TABLE INT8_TBL(q1 int8, q2 int8);
CREATE TABLE TEXT_TBL (f1 text);
CREATE TABLE VARCHAR_TBL(f1 varchar(4));
--# describe
SELECT pg_sleep(0.1)
--# describe
SELECT pg_sleep(0.1)
--# describe
SELECT pg_sleep(0.1)
--# describe
SELECT timestamp 'infinity' = timestamp '+infinity' AS t
--# describe
SELECT pg_input_is_valid('now', 'timestamp')
--# describe
SELECT pg_input_is_valid('garbage', 'timestamp')
--# describe
SELECT pg_input_is_valid('2001-01-01 00:00 Nehwon/Lankhmar', 'timestamp')
--# describe
SELECT * FROM pg_input_error_info('garbage', 'timestamp')
--# describe
SELECT * FROM pg_input_error_info('2001-01-01 00:00 Nehwon/Lankhmar', 'timestamp')
--# describe
SELECT '4714-11-24 00:00:00 BC'::timestamp
--# describe
SELECT '4714-11-23 23:59:59 BC'::timestamp
--# describe
SELECT '294276-12-31 23:59:59'::timestamp
--# describe
SELECT '294277-01-01 00:00:00'::timestamp
--# describe
SELECT date_trunc( 'week', timestamp '2004-02-29 15:44:17.71393' ) AS week_trunc
--# describe
SELECT
  str,
  interval,
  date_trunc(str, ts) = date_bin(interval::interval, ts, timestamp '2001-01-01') AS equal
FROM (
  VALUES
  ('week', '7 d'),
  ('day', '1 d'),
  ('hour', '1 h'),
  ('minute', '1 m'),
  ('second', '1 s'),
  ('millisecond', '1 ms'),
  ('microsecond', '1 us')
) intervals (str, interval),
(VALUES (timestamp '2020-02-29 15:44:17.71393')) ts (ts)
--# describe
SELECT
  str,
  interval,
  date_trunc(str, ts) = date_bin(interval::interval, ts, timestamp '2000-01-01 BC') AS equal
FROM (
  VALUES
  ('week', '7 d'),
  ('day', '1 d'),
  ('hour', '1 h'),
  ('minute', '1 m'),
  ('second', '1 s'),
  ('millisecond', '1 ms'),
  ('microsecond', '1 us')
) intervals (str, interval),
(VALUES (timestamp '0055-6-10 15:44:17.71393 BC')) ts (ts)
--# describe
SELECT
  str,
  interval,
  date_trunc(str, ts) = date_bin(interval::interval, ts, timestamp '2020-03-02') AS equal
FROM (
  VALUES
  ('week', '7 d'),
  ('day', '1 d'),
  ('hour', '1 h'),
  ('minute', '1 m'),
  ('second', '1 s'),
  ('millisecond', '1 ms'),
  ('microsecond', '1 us')
) intervals (str, interval),
(VALUES (timestamp '2020-02-29 15:44:17.71393')) ts (ts)
--# describe
SELECT
  str,
  interval,
  date_trunc(str, ts) = date_bin(interval::interval, ts, timestamp '0055-06-17 BC') AS equal
FROM (
  VALUES
  ('week', '7 d'),
  ('day', '1 d'),
  ('hour', '1 h'),
  ('minute', '1 m'),
  ('second', '1 s'),
  ('millisecond', '1 ms'),
  ('microsecond', '1 us')
) intervals (str, interval),
(VALUES (timestamp '0055-6-10 15:44:17.71393 BC')) ts (ts)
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
(VALUES (timestamp '2020-02-11 15:44:17.71393')) ts (ts),
(VALUES (timestamp '2001-01-01')) origin (origin)
--# describe
SELECT date_bin('5 min'::interval, timestamp '2020-02-01 01:01:01', timestamp '2020-02-01 00:02:30')
--# describe
SELECT date_bin('30 minutes'::interval, timestamp '2024-02-01 15:00:00', timestamp '2024-02-01 17:00:00')
--# describe
SELECT date_bin('5 months'::interval, timestamp '2020-02-01 01:01:01', timestamp '2001-01-01')
--# describe
SELECT date_bin('5 years'::interval,  timestamp '2020-02-01 01:01:01', timestamp '2001-01-01')
--# describe
SELECT date_bin('0 days'::interval, timestamp '1970-01-01 01:00:00' , timestamp '1970-01-01 00:00:00')
--# describe
SELECT date_bin('-2 days'::interval, timestamp '1970-01-01 01:00:00' , timestamp '1970-01-01 00:00:00')
--# describe
select date_bin('15 minutes'::interval, timestamp '294276-12-30', timestamp '4000-12-20 BC')
--# describe
select date_bin('200000000 days'::interval, '2024-02-01'::timestamp, '2024-01-01'::timestamp)
--# describe
select date_bin('365000 days'::interval, '4400-01-01 BC'::timestamp, '4000-01-01 BC'::timestamp)
--# describe
SELECT date_part('epoch', '294270-01-01 00:00:00'::timestamp)
--# describe
SELECT extract(epoch from '294270-01-01 00:00:00'::timestamp)
--# describe
SELECT extract(epoch from '5000-01-01 00:00:00'::timestamp)
--# describe
SELECT timestamp '294276-12-31 23:59:59' - timestamp '1999-12-23 19:59:04.224193' AS ok
--# describe
SELECT timestamp '294276-12-31 23:59:59' - timestamp '1999-12-23 19:59:04.224192' AS overflows
--# describe
SELECT to_char(d, 'FF1 FF2 FF3 FF4 FF5 FF6  ff1 ff2 ff3 ff4 ff5 ff6  MS US')
   FROM (VALUES
       ('2018-11-02 12:34:56'::timestamp),
       ('2018-11-02 12:34:56.78'),
       ('2018-11-02 12:34:56.78901'),
       ('2018-11-02 12:34:56.78901234')
   ) d(d)
--# describe
SELECT i,
       to_char(i * interval '1mon', 'rm'),
       to_char(i * interval '1mon', 'RM')
    FROM generate_series(-13, 13) i
--# describe
SELECT make_timestamp(2014, 12, 28, 6, 30, 45.887)
--# describe
SELECT make_timestamp(-44, 3, 15, 12, 30, 15)
--# describe
select make_timestamp(0, 7, 15, 12, 30, 15)
--# describe
select * from generate_series('2020-01-01 00:00'::timestamp,
                              '2020-01-02 03:00'::timestamp,
                              '1 hour'::interval)
--# describe
select generate_series('2022-01-01 00:00'::timestamp,
                       'infinity'::timestamp,
                       '1 month'::interval) limit 10
--# describe
select * from generate_series('2020-01-01 00:00'::timestamp,
                              '2020-01-02 03:00'::timestamp,
                              '0 hour'::interval)
--# describe
select generate_series(timestamp '1995-08-06 12:12:12', timestamp '1996-08-06 12:12:12', interval 'infinity')
--# describe
select generate_series(timestamp '1995-08-06 12:12:12', timestamp '1996-08-06 12:12:12', interval '-infinity')
--# describe
select timestamp 'infinity' - timestamp 'infinity'
--# describe
select timestamp 'infinity' - timestamp '-infinity'
--# describe
select timestamp '-infinity' - timestamp 'infinity'
--# describe
select timestamp '-infinity' - timestamp '-infinity'
--# describe
select timestamp 'infinity' - timestamp '1995-08-06 12:12:12'
--# describe
select timestamp '-infinity' - timestamp '1995-08-06 12:12:12'
--# describe
select age(timestamp 'infinity')
--# describe
select age(timestamp '-infinity')
--# describe
select age(timestamp 'infinity', timestamp 'infinity')
--# describe
select age(timestamp 'infinity', timestamp '-infinity')
--# describe
select age(timestamp '-infinity', timestamp 'infinity')
--# describe
select age(timestamp '-infinity', timestamp '-infinity')

-- Ported from PostgreSQL 17 src/test/regress/sql/horology.sql (PostgreSQL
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
CREATE TABLE TEMP_TIMESTAMP (f1 timestamp with time zone);
--# describe
SELECT timestamp with time zone '20011227 040506+08'
--# describe
SELECT timestamp with time zone '20011227 040506-08'
--# describe
SELECT timestamp with time zone '20011227 040506.789+08'
--# describe
SELECT timestamp with time zone '20011227 040506.789-08'
--# describe
SELECT timestamp with time zone '20011227T040506+08'
--# describe
SELECT timestamp with time zone '20011227T040506-08'
--# describe
SELECT timestamp with time zone '20011227T040506.789+08'
--# describe
SELECT timestamp with time zone '20011227T040506.789-08'
--# describe
SELECT timestamp with time zone '2001-12-27 04:05:06.789-08'
--# describe
SELECT timestamp with time zone '2001.12.27 04:05:06.789-08'
--# describe
SELECT timestamp with time zone '2001/12/27 04:05:06.789-08'
--# describe
SELECT timestamp with time zone '12/27/2001 04:05:06.789-08'
--# describe
SELECT timestamp with time zone '2001-12-27 04:05:06.789 MET DST'
--# describe
SELECT timestamp with time zone '2001-12-27 allballs'
--# describe
SELECT timestamp with time zone '27/12/2001 04:05:06.789-08'
--# describe
SELECT timestamp with time zone '27/12/2001 04:05:06.789-08'
--# describe
SELECT timestamp with time zone 'J2452271+08'
--# describe
SELECT timestamp with time zone 'J2452271-08'
--# describe
SELECT timestamp with time zone 'J2452271.5+08'
--# describe
SELECT timestamp with time zone 'J2452271.5-08'
--# describe
SELECT timestamp with time zone 'J2452271 04:05:06+08'
--# describe
SELECT timestamp with time zone 'J2452271 04:05:06-08'
--# describe
SELECT timestamp with time zone 'J2452271T040506+08'
--# describe
SELECT timestamp with time zone 'J2452271T040506-08'
--# describe
SELECT timestamp with time zone 'J2452271T040506.789+08'
--# describe
SELECT timestamp with time zone 'J2452271T040506.789-08'
--# describe
SELECT timestamp with time zone '12.27.2001 04:05:06.789+08'
--# describe
SELECT timestamp with time zone '12.27.2001 04:05:06.789-08'
--# describe
SELECT timestamp with time zone '27.12.2001 04:05:06.789+08'
--# describe
SELECT timestamp with time zone '27.12.2001 04:05:06.789-08'
--# describe
SELECT time without time zone '040506.789+08'
--# describe
SELECT time without time zone '040506.789-08'
--# describe
SELECT time without time zone 'T040506.789+08'
--# describe
SELECT time without time zone 'T040506.789-08'
--# describe
SELECT time with time zone '040506.789+08'
--# describe
SELECT time with time zone '040506.789-08'
--# describe
SELECT time with time zone 'T040506.789+08'
--# describe
SELECT time with time zone 'T040506.789-08'
--# describe
SELECT time with time zone 'T040506.789 +08'
--# describe
SELECT time with time zone 'T040506.789 -08'
--# describe
SELECT time with time zone 'T040506.789 America/Los_Angeles'
--# describe
SELECT time with time zone '2001-12-27 T040506.789 America/Los_Angeles'
--# describe
SELECT time with time zone 'J2452271 T040506.789 America/Los_Angeles'
--# describe
SELECT time without time zone '040506.07'
--# describe
SELECT time without time zone '04:05:06.07'
--# describe
SELECT time without time zone '040506'
--# describe
SELECT time without time zone '04:05:06'
--# describe
SELECT time without time zone '0405'
--# describe
SELECT time without time zone '04:05'
--# describe
SELECT time without time zone 'T040506.07'
--# describe
SELECT time without time zone 'T04:05:06.07'
--# describe
SELECT time without time zone 'T040506'
--# describe
SELECT time without time zone 'T04:05:06'
--# describe
SELECT time without time zone 'T0405'
--# describe
SELECT time without time zone 'T04:05'
--# describe
SELECT time without time zone 'T04'
--# describe
SELECT time with time zone '040506.07+08'
--# describe
SELECT time with time zone '04:05:06.07+08'
--# describe
SELECT time with time zone '040506+08'
--# describe
SELECT time with time zone '04:05:06+08'
--# describe
SELECT time with time zone '0405+08'
--# describe
SELECT time with time zone '04:05+08'
--# describe
SELECT time with time zone 'T040506.07+08'
--# describe
SELECT time with time zone 'T04:05:06.07+08'
--# describe
SELECT time with time zone 'T040506+08'
--# describe
SELECT time with time zone 'T04:05:06+08'
--# describe
SELECT time with time zone 'T0405+08'
--# describe
SELECT time with time zone 'T04:05+08'
--# describe
SELECT time with time zone 'T04+08'
--# describe
SELECT date 'J1520447' AS "Confucius' Birthday"
--# describe
SELECT date 'J0' AS "Julian Epoch"
--# describe
SELECT date '1995-08-06  J J J'
--# describe
SELECT date 'J J 1520447'
--# describe
SELECT timestamp with time zone 'Y2001M12D27H04M05S06.789+08'
--# describe
SELECT timestamp with time zone 'Y2001M12D27H04MM05S06.789-08'
--# describe
SELECT date '1995-08-06 epoch'
--# describe
SELECT date '1995-08-06 infinity'
--# describe
SELECT date '1995-08-06 -infinity'
--# describe
SELECT date 'today infinity'
--# describe
SELECT date '-infinity infinity'
--# describe
SELECT timestamp '1995-08-06 epoch'
--# describe
SELECT timestamp '1995-08-06 infinity'
--# describe
SELECT timestamp '1995-08-06 -infinity'
--# describe
SELECT timestamp 'epoch 01:01:01'
--# describe
SELECT timestamp 'infinity 01:01:01'
--# describe
SELECT timestamp '-infinity 01:01:01'
--# describe
SELECT timestamp 'now epoch'
--# describe
SELECT timestamp '-infinity infinity'
--# describe
SELECT timestamptz '1995-08-06 epoch'
--# describe
SELECT timestamptz '1995-08-06 infinity'
--# describe
SELECT timestamptz '1995-08-06 -infinity'
--# describe
SELECT timestamptz 'epoch 01:01:01'
--# describe
SELECT timestamptz 'infinity 01:01:01'
--# describe
SELECT timestamptz '-infinity 01:01:01'
--# describe
SELECT timestamptz 'now epoch'
--# describe
SELECT timestamptz '-infinity infinity'
--# describe
SELECT date '1981-02-03' + time '04:05:06' AS "Date + Time"
--# describe
SELECT date '1991-02-03' + time with time zone '04:05:06 PST' AS "Date + Time PST"
--# describe
SELECT date '2001-02-03' + time with time zone '04:05:06 UTC' AS "Date + Time UTC"
--# describe
SELECT date '1991-02-03' + interval '2 years' AS "Add Two Years"
--# describe
SELECT date '2001-12-13' - interval '2 years' AS "Subtract Two Years"
--# describe
SELECT date '1991-02-03' - time '04:05:06' AS "Subtract Time"
--# describe
SELECT date '1991-02-03' - time with time zone '04:05:06 UTC' AS "Subtract Time UTC"
--# describe
SELECT timestamp without time zone '1996-03-01' - interval '1 second' AS "Feb 29"
--# describe
SELECT timestamp without time zone '1999-03-01' - interval '1 second' AS "Feb 28"
--# describe
SELECT timestamp without time zone '2000-03-01' - interval '1 second' AS "Feb 29"
--# describe
SELECT timestamp without time zone '1999-12-01' + interval '1 month - 1 second' AS "Dec 31"
--# describe
SELECT timestamp without time zone 'Jan 1, 4713 BC' + interval '106000000 days' AS "Feb 23, 285506"
--# describe
SELECT timestamp without time zone 'Jan 1, 4713 BC' + interval '107000000 days' AS "Jan 20, 288244"
--# describe
SELECT timestamp without time zone 'Jan 1, 4713 BC' + interval '109203489 days' AS "Dec 31, 294276"
--# describe
SELECT timestamp without time zone '2000-01-01' - interval '2483590 days' AS "out of range"
--# describe
SELECT timestamp without time zone '294276-12-31 23:59:59' + interval '9223372036854775807 microseconds' AS "out of range"
--# describe
SELECT timestamp without time zone '12/31/294276' - timestamp without time zone '12/23/1999' AS "106751991 Days"
--# describe
SELECT (timestamp without time zone 'today' = (timestamp without time zone 'yesterday' + interval '1 day')) as "True"
--# describe
SELECT (timestamp without time zone 'today' = (timestamp without time zone 'tomorrow' - interval '1 day')) as "True"
--# describe
SELECT (timestamp without time zone 'today 10:30' = (timestamp without time zone 'yesterday' + interval '1 day 10 hr 30 min')) as "True"
--# describe
SELECT (timestamp without time zone '10:30 today' = (timestamp without time zone 'yesterday' + interval '1 day 10 hr 30 min')) as "True"
--# describe
SELECT (timestamp without time zone 'tomorrow' = (timestamp without time zone 'yesterday' + interval '2 days')) as "True"
--# describe
SELECT (timestamp without time zone 'tomorrow 16:00:00' = (timestamp without time zone 'today' + interval '1 day 16 hours')) as "True"
--# describe
SELECT (timestamp without time zone '16:00:00 tomorrow' = (timestamp without time zone 'today' + interval '1 day 16 hours')) as "True"
--# describe
SELECT (timestamp without time zone 'yesterday 12:34:56' = (timestamp without time zone 'tomorrow' - interval '2 days - 12:34:56')) as "True"
--# describe
SELECT (timestamp without time zone '12:34:56 yesterday' = (timestamp without time zone 'tomorrow' - interval '2 days - 12:34:56')) as "True"
--# describe
SELECT (timestamp without time zone 'tomorrow' > 'now') as "True"
--# describe
SELECT date '1994-01-01' + time '11:00' AS "Jan_01_1994_11am"
--# describe
SELECT date '1994-01-01' + time '10:00' AS "Jan_01_1994_10am"
--# describe
SELECT date '1994-01-01' + timetz '11:00-5' AS "Jan_01_1994_8am"
--# describe
SELECT timestamptz(date '1994-01-01', time with time zone '11:00-5') AS "Jan_01_1994_8am"
--# describe
SELECT d1 + interval '1 year' AS one_year FROM TIMESTAMP_TBL
--# describe
SELECT d1 - interval '1 year' AS one_year FROM TIMESTAMP_TBL
--# describe
SELECT timestamp with time zone '1996-03-01' - interval '1 second' AS "Feb 29"
--# describe
SELECT timestamp with time zone '1999-03-01' - interval '1 second' AS "Feb 28"
--# describe
SELECT timestamp with time zone '2000-03-01' - interval '1 second' AS "Feb 29"
--# describe
SELECT timestamp with time zone '1999-12-01' + interval '1 month - 1 second' AS "Dec 31"
--# describe
SELECT timestamp with time zone '2000-01-01' - interval '2483590 days' AS "out of range"
--# describe
SELECT timestamp with time zone '294276-12-31 23:59:59 UTC' + interval '9223372036854775807 microseconds' AS "out of range"
--# describe
SELECT (timestamp with time zone 'today' = (timestamp with time zone 'yesterday' + interval '1 day')) as "True"
--# describe
SELECT (timestamp with time zone 'today' = (timestamp with time zone 'tomorrow' - interval '1 day')) as "True"
--# describe
SELECT (timestamp with time zone 'tomorrow' = (timestamp with time zone 'yesterday' + interval '2 days')) as "True"
--# describe
SELECT (timestamp with time zone 'tomorrow' > 'now') as "True"
--# describe
SELECT timestamp with time zone '2005-04-02 12:00-07' + interval '1 day' as "Apr 3, 12:00"
--# describe
SELECT timestamp with time zone '2005-04-02 12:00-07' + interval '24 hours' as "Apr 3, 13:00"
--# describe
SELECT timestamp with time zone '2005-04-03 12:00-06' - interval '1 day' as "Apr 2, 12:00"
--# describe
SELECT timestamp with time zone '2005-04-03 12:00-06' - interval '24 hours' as "Apr 2, 11:00"
--# describe
SELECT timestamptz(date '1994-01-01', time '11:00') AS "Jan_01_1994_10am"
--# describe
SELECT timestamptz(date '1994-01-01', time '10:00') AS "Jan_01_1994_9am"
--# describe
SELECT timestamptz(date '1994-01-01', time with time zone '11:00-8') AS "Jan_01_1994_11am"
--# describe
SELECT timestamptz(date '1994-01-01', time with time zone '10:00-8') AS "Jan_01_1994_10am"
--# describe
SELECT timestamptz(date '1994-01-01', time with time zone '11:00-5') AS "Jan_01_1994_8am"
--# describe
SELECT d1 + interval '1 year' AS one_year FROM TIMESTAMPTZ_TBL
--# describe
SELECT d1 - interval '1 year' AS one_year FROM TIMESTAMPTZ_TBL
--# describe
SELECT CAST(time '01:02' AS interval) AS "+01:02"
--# describe
SELECT CAST(interval '02:03' AS time) AS "02:03:00"
--# describe
SELECT CAST(interval '-02:03' AS time) AS "21:57:00"
--# describe
SELECT CAST(interval '-9223372022400000000 us' AS time) AS "00:00:00"
--# describe
SELECT time '01:30' + interval '02:01' AS "03:31:00"
--# describe
SELECT time '01:30' - interval '02:01' AS "23:29:00"
--# describe
SELECT time '02:30' + interval '36:01' AS "14:31:00"
--# describe
SELECT time '03:30' + interval '1 month 04:01' AS "07:31:00"
--# describe
SELECT CAST(time with time zone '01:02-08' AS interval) AS "+00:01"
--# describe
SELECT CAST(interval '02:03' AS time with time zone) AS "02:03:00-08"
--# describe
SELECT time with time zone '01:30-08' - interval '02:01' AS "23:29:00-08"
--# describe
SELECT time with time zone '02:30-08' + interval '36:01' AS "14:31:00-08"
--# describe
SELECT CAST(CAST(date 'today' + time with time zone '05:30'
            + interval '02:01' AS time with time zone) AS time) AS "07:31:00"
--# describe
SELECT CAST(cast(date 'today' + time with time zone '03:30'
  + interval '1 month 04:01' as timestamp without time zone) AS time) AS "07:31:00"
--# describe
SELECT t.d1 AS t, i.f1 AS i, t.d1 + i.f1 AS "add", t.d1 - i.f1 AS "subtract"
  FROM TIMESTAMP_TBL t, INTERVAL_TBL i
  WHERE t.d1 BETWEEN '1990-01-01' AND '2001-01-01'
    AND i.f1 BETWEEN '00:00' AND '23:00'
  ORDER BY 1,2
--# describe
SELECT t.f1 AS t, i.f1 AS i, t.f1 + i.f1 AS "add", t.f1 - i.f1 AS "subtract"
  FROM TIME_TBL t, INTERVAL_TBL i
  WHERE isfinite(i.f1)
  ORDER BY 1,2
--# describe
SELECT t.f1 AS t, i.f1 AS i, t.f1 + i.f1 AS "add", t.f1 - i.f1 AS "subtract"
  FROM TIMETZ_TBL t, INTERVAL_TBL i
  WHERE isfinite(i.f1)
  ORDER BY 1,2
--# describe
SELECT (timestamp with time zone '2000-11-27', timestamp with time zone '2000-11-28')
  OVERLAPS (timestamp with time zone '2000-11-27 12:00', timestamp with time zone '2000-11-30') AS "True"
--# describe
SELECT (timestamp with time zone '2000-11-26', timestamp with time zone '2000-11-27')
  OVERLAPS (timestamp with time zone '2000-11-27 12:00', timestamp with time zone '2000-11-30') AS "False"
--# describe
SELECT (timestamp with time zone '2000-11-27', timestamp with time zone '2000-11-28')
  OVERLAPS (timestamp with time zone '2000-11-27 12:00', interval '1 day') AS "True"
--# describe
SELECT (timestamp with time zone '2000-11-27', interval '12 hours')
  OVERLAPS (timestamp with time zone '2000-11-27 12:00', timestamp with time zone '2000-11-30') AS "False"
--# describe
SELECT (timestamp with time zone '2000-11-27', interval '12 hours')
  OVERLAPS (timestamp with time zone '2000-11-27', interval '12 hours') AS "True"
--# describe
SELECT (timestamp with time zone '2000-11-27', interval '12 hours')
  OVERLAPS (timestamp with time zone '2000-11-27 12:00', interval '12 hours') AS "False"
--# describe
SELECT (timestamp without time zone '2000-11-27', timestamp without time zone '2000-11-28')
  OVERLAPS (timestamp without time zone '2000-11-27 12:00', timestamp without time zone '2000-11-30') AS "True"
--# describe
SELECT (timestamp without time zone '2000-11-26', timestamp without time zone '2000-11-27')
  OVERLAPS (timestamp without time zone '2000-11-27 12:00', timestamp without time zone '2000-11-30') AS "False"
--# describe
SELECT (timestamp without time zone '2000-11-27', timestamp without time zone '2000-11-28')
  OVERLAPS (timestamp without time zone '2000-11-27 12:00', interval '1 day') AS "True"
--# describe
SELECT (timestamp without time zone '2000-11-27', interval '12 hours')
  OVERLAPS (timestamp without time zone '2000-11-27 12:00', timestamp without time zone '2000-11-30') AS "False"
--# describe
SELECT (timestamp without time zone '2000-11-27', interval '12 hours')
  OVERLAPS (timestamp without time zone '2000-11-27', interval '12 hours') AS "True"
--# describe
SELECT (timestamp without time zone '2000-11-27', interval '12 hours')
  OVERLAPS (timestamp without time zone '2000-11-27 12:00', interval '12 hours') AS "False"
--# describe
SELECT (time '00:00', time '01:00')
  OVERLAPS (time '00:30', time '01:30') AS "True"
--# describe
SELECT (time '00:00', interval '1 hour')
  OVERLAPS (time '00:30', interval '1 hour') AS "True"
--# describe
SELECT (time '00:00', interval '1 hour')
  OVERLAPS (time '01:30', interval '1 hour') AS "False"
--# describe
SELECT (time '00:00', interval '1 hour')
  OVERLAPS (time '01:30', interval '1 day') AS "False"
--# describe
INSERT INTO TEMP_TIMESTAMP (f1)
  SELECT d1 FROM TIMESTAMP_TBL
  WHERE d1 BETWEEN '13-jun-1957' AND '1-jan-1997'
   OR d1 BETWEEN '1-jan-1999' AND '1-jan-2010'
--# describe
SELECT f1 AS "timestamp"
  FROM TEMP_TIMESTAMP
  ORDER BY "timestamp"
--# describe
SELECT d.f1 AS "timestamp", t.f1 AS "interval", d.f1 + t.f1 AS plus
  FROM TEMP_TIMESTAMP d, INTERVAL_TBL t
  ORDER BY plus, "timestamp", "interval"
--# describe
SELECT d.f1 AS "timestamp", t.f1 AS "interval", d.f1 - t.f1 AS minus
  FROM TEMP_TIMESTAMP d, INTERVAL_TBL t
  ORDER BY minus, "timestamp", "interval"
--# describe
SELECT d.f1 AS "timestamp",
   timestamp with time zone '1980-01-06 00:00 GMT' AS gpstime_zero,
   d.f1 - timestamp with time zone '1980-01-06 00:00 GMT' AS difference
  FROM TEMP_TIMESTAMP d
  ORDER BY difference
--# describe
SELECT d1.f1 AS timestamp1, d2.f1 AS timestamp2, d1.f1 - d2.f1 AS difference
  FROM TEMP_TIMESTAMP d1, TEMP_TIMESTAMP d2
  ORDER BY timestamp1, timestamp2, difference
--# describe
SELECT f1 AS "timestamp", date(f1) AS date
  FROM TEMP_TIMESTAMP
  WHERE f1 <> timestamp 'now'
  ORDER BY date, "timestamp"
--# describe
SELECT '2202020-10-05'::date::timestamp
--# describe
SELECT '2202020-10-05'::date > '2020-10-05'::timestamp as t
--# describe
SELECT '2020-10-05'::timestamp > '2202020-10-05'::date as f
--# describe
SELECT '2202020-10-05'::date::timestamptz
--# describe
SELECT '2202020-10-05'::date > '2020-10-05'::timestamptz as t
--# describe
SELECT '2020-10-05'::timestamptz > '2202020-10-05'::date as f
--# describe
SELECT '4714-11-24 BC'::date::timestamptz
--# describe
SELECT '4714-11-24 BC'::date::timestamptz
--# describe
SELECT '4714-11-24 BC'::date < '2020-10-05'::timestamptz as t
--# describe
SELECT '2020-10-05'::timestamptz >= '4714-11-24 BC'::date as t
--# describe
SELECT '4714-11-24 BC'::timestamp < '2020-10-05'::timestamptz as t
--# describe
SELECT '2020-10-05'::timestamptz >= '4714-11-24 BC'::timestamp as t
--# describe
select count(*) from date_tbl
  where f1 between '1997-01-01' and '1998-01-01'
--# describe
select count(*) from date_tbl
  where f1 not between '1997-01-01' and '1998-01-01'
--# describe
select count(*) from date_tbl
  where f1 between symmetric '1997-01-01' and '1998-01-01'
--# describe
select count(*) from date_tbl
  where f1 not between symmetric '1997-01-01' and '1998-01-01'
--# describe
SELECT d1 AS us_postgres FROM TIMESTAMP_TBL
--# describe
SELECT d1 AS us_iso FROM TIMESTAMP_TBL
--# describe
SELECT d1 AS us_sql FROM TIMESTAMP_TBL
--# describe
INSERT INTO TIMESTAMP_TBL VALUES('13/06/1957')
--# describe
SELECT count(*) as one FROM TIMESTAMP_TBL WHERE d1 = 'Jun 13 1957'
--# describe
SELECT d1 AS european_postgres FROM TIMESTAMP_TBL
--# describe
SELECT d1 AS european_iso FROM TIMESTAMP_TBL
--# describe
SELECT d1 AS european_sql FROM TIMESTAMP_TBL
--# describe
SELECT to_timestamp('0097/Feb/16 --> 08:14:30', 'YYYY/Mon/DD --> HH:MI:SS')
--# describe
SELECT to_timestamp('97/2/16 8:14:30', 'FMYYYY/FMMM/FMDD FMHH:FMMI:FMSS')
--# describe
SELECT to_timestamp('2011$03!18 23_38_15', 'YYYY-MM-DD HH24:MI:SS')
--# describe
SELECT to_timestamp('1985 January 12', 'YYYY FMMonth DD')
--# describe
SELECT to_timestamp('1985 FMMonth 12', 'YYYY "FMMonth" DD')
--# describe
SELECT to_timestamp('1985 \ 12', 'YYYY \\ DD')
--# describe
SELECT to_timestamp('My birthday-> Year: 1976, Month: May, Day: 16',
                    '"My birthday-> Year:" YYYY, "Month:" FMMonth, "Day:" DD')
--# describe
SELECT to_timestamp('1,582nd VIII 21', 'Y,YYYth FMRM DD')
--# describe
SELECT to_timestamp('15 "text between quote marks" 98 54 45',
                    E'HH24 "\\"text between quote marks\\"" YY MI SS')
--# describe
SELECT to_timestamp('05121445482000', 'MMDDHH24MISSYYYY')
--# describe
SELECT to_timestamp('2000January09Sunday', 'YYYYFMMonthDDFMDay')
--# describe
SELECT to_timestamp('97/Feb/16', 'YYMonDD')
--# describe
SELECT to_timestamp('97/Feb/16', 'YY:Mon:DD')
--# describe
SELECT to_timestamp('97/Feb/16', 'FXYY:Mon:DD')
--# describe
SELECT to_timestamp('97/Feb/16', 'FXYY/Mon/DD')
--# describe
SELECT to_timestamp('19971116', 'YYYYMMDD')
--# describe
SELECT to_timestamp('20000-1116', 'YYYY-MMDD')
--# describe
SELECT to_timestamp('1997 AD 11 16', 'YYYY BC MM DD')
--# describe
SELECT to_timestamp('1997 BC 11 16', 'YYYY BC MM DD')
--# describe
SELECT to_timestamp('1997 A.D. 11 16', 'YYYY B.C. MM DD')
--# describe
SELECT to_timestamp('1997 B.C. 11 16', 'YYYY B.C. MM DD')
--# describe
SELECT to_timestamp('9-1116', 'Y-MMDD')
--# describe
SELECT to_timestamp('95-1116', 'YY-MMDD')
--# describe
SELECT to_timestamp('995-1116', 'YYY-MMDD')
--# describe
SELECT to_timestamp('2005426', 'YYYYWWD')
--# describe
SELECT to_timestamp('2005300', 'YYYYDDD')
--# describe
SELECT to_timestamp('2005527', 'IYYYIWID')
--# describe
SELECT to_timestamp('005527', 'IYYIWID')
--# describe
SELECT to_timestamp('05527', 'IYIWID')
--# describe
SELECT to_timestamp('5527', 'IIWID')
--# describe
SELECT to_timestamp('2005364', 'IYYYIDDD')
--# describe
SELECT to_timestamp('20050302', 'YYYYMMDD')
--# describe
SELECT to_timestamp('2005 03 02', 'YYYYMMDD')
--# describe
SELECT to_timestamp(' 2005 03 02', 'YYYYMMDD')
--# describe
SELECT to_timestamp('  20050302', 'YYYYMMDD')
--# describe
SELECT to_timestamp('2011-12-18 11:38 AM', 'YYYY-MM-DD HH12:MI PM')
--# describe
SELECT to_timestamp('2011-12-18 11:38 PM', 'YYYY-MM-DD HH12:MI PM')
--# describe
SELECT to_timestamp('2011-12-18 11:38 A.M.', 'YYYY-MM-DD HH12:MI P.M.')
--# describe
SELECT to_timestamp('2011-12-18 11:38 P.M.', 'YYYY-MM-DD HH12:MI P.M.')
--# describe
SELECT to_timestamp('2011-12-18 11:38 +05',    'YYYY-MM-DD HH12:MI TZH')
--# describe
SELECT to_timestamp('2011-12-18 11:38 -05',    'YYYY-MM-DD HH12:MI TZH')
--# describe
SELECT to_timestamp('2011-12-18 11:38 +05:20', 'YYYY-MM-DD HH12:MI TZH:TZM')
--# describe
SELECT to_timestamp('2011-12-18 11:38 -05:20', 'YYYY-MM-DD HH12:MI TZH:TZM')
--# describe
SELECT to_timestamp('2011-12-18 11:38 20',     'YYYY-MM-DD HH12:MI TZM')
--# describe
SELECT to_timestamp('2011-12-18 11:38 EST', 'YYYY-MM-DD HH12:MI TZ')
--# describe
SELECT to_timestamp('2011-12-18 11:38 -05', 'YYYY-MM-DD HH12:MI TZ')
--# describe
SELECT to_timestamp('2011-12-18 11:38 +01:30', 'YYYY-MM-DD HH12:MI TZ')
--# describe
SELECT to_timestamp('2011-12-18 11:38 MSK', 'YYYY-MM-DD HH12:MI TZ')
--# describe
SELECT to_timestamp('2011-12-18 11:38ESTFOO24', 'YYYY-MM-DD HH12:MITZFOOSS')
--# describe
SELECT to_timestamp('2011-12-18 11:38-05FOO24', 'YYYY-MM-DD HH12:MITZFOOSS')
--# describe
SELECT to_timestamp('2011-12-18 11:38 JUNK', 'YYYY-MM-DD HH12:MI TZ')
--# describe
SELECT to_timestamp('2011-12-18 11:38 ...', 'YYYY-MM-DD HH12:MI TZ')
--# describe
SELECT to_timestamp('2011-12-18 11:38 -05', 'YYYY-MM-DD HH12:MI OF')
--# describe
SELECT to_timestamp('2011-12-18 11:38 +01:30', 'YYYY-MM-DD HH12:MI OF')
--# describe
SELECT to_timestamp('2011-12-18 11:38 +xyz', 'YYYY-MM-DD HH12:MI OF')
--# describe
SELECT to_timestamp('2011-12-18 11:38 +01:xyz', 'YYYY-MM-DD HH12:MI OF')
--# describe
SELECT to_timestamp('2018-11-02 12:34:56.025', 'YYYY-MM-DD HH24:MI:SS.MS')
--# describe
SELECT i, to_timestamp('2018-11-02 12:34:56', 'YYYY-MM-DD HH24:MI:SS.FF' || i) FROM generate_series(1, 6) i
--# describe
SELECT i, to_timestamp('2018-11-02 12:34:56.1', 'YYYY-MM-DD HH24:MI:SS.FF' || i) FROM generate_series(1, 6) i
--# describe
SELECT i, to_timestamp('2018-11-02 12:34:56.12', 'YYYY-MM-DD HH24:MI:SS.FF' || i) FROM generate_series(1, 6) i
--# describe
SELECT i, to_timestamp('2018-11-02 12:34:56.123', 'YYYY-MM-DD HH24:MI:SS.FF' || i) FROM generate_series(1, 6) i
--# describe
SELECT i, to_timestamp('2018-11-02 12:34:56.1234', 'YYYY-MM-DD HH24:MI:SS.FF' || i) FROM generate_series(1, 6) i
--# describe
SELECT i, to_timestamp('2018-11-02 12:34:56.12345', 'YYYY-MM-DD HH24:MI:SS.FF' || i) FROM generate_series(1, 6) i
--# describe
SELECT i, to_timestamp('2018-11-02 12:34:56.123456', 'YYYY-MM-DD HH24:MI:SS.FF' || i) FROM generate_series(1, 6) i
--# describe
SELECT i, to_timestamp('2018-11-02 12:34:56.123456789', 'YYYY-MM-DD HH24:MI:SS.FF' || i) FROM generate_series(1, 6) i
--# describe
SELECT i, to_timestamp('20181102123456123456', 'YYYYMMDDHH24MISSFF' || i) FROM generate_series(1, 6) i
--# describe
SELECT to_date('1 4 1902', 'Q MM YYYY')
--# describe
SELECT to_date('3 4 21 01', 'W MM CC YY')
--# describe
SELECT to_date('2458872', 'J')
--# describe
SELECT to_date('44-02-01 BC','YYYY-MM-DD BC')
--# describe
SELECT to_date('-44-02-01','YYYY-MM-DD')
--# describe
SELECT to_date('-44-02-01 BC','YYYY-MM-DD BC')
--# describe
SELECT to_timestamp('44-02-01 11:12:13 BC','YYYY-MM-DD HH24:MI:SS BC')
--# describe
SELECT to_timestamp('-44-02-01 11:12:13','YYYY-MM-DD HH24:MI:SS')
--# describe
SELECT to_timestamp('-44-02-01 11:12:13 BC','YYYY-MM-DD HH24:MI:SS BC')
--# describe
SELECT to_timestamp('2011-12-18 23:38:15', 'YYYY-MM-DD  HH24:MI:SS')
--# describe
SELECT to_timestamp('2011-12-18  23:38:15', 'YYYY-MM-DD  HH24:MI:SS')
--# describe
SELECT to_timestamp('2011-12-18   23:38:15', 'YYYY-MM-DD  HH24:MI:SS')
--# describe
SELECT to_timestamp('2011-12-18  23:38:15', 'YYYY-MM-DD HH24:MI:SS')
--# describe
SELECT to_timestamp('2011-12-18  23:38:15', 'YYYY-MM-DD  HH24:MI:SS')
--# describe
SELECT to_timestamp('2011-12-18  23:38:15', 'YYYY-MM-DD   HH24:MI:SS')
--# describe
SELECT to_timestamp('2000+   JUN', 'YYYY/MON')
--# describe
SELECT to_timestamp('  2000 +JUN', 'YYYY/MON')
--# describe
SELECT to_timestamp(' 2000 +JUN', 'YYYY//MON')
--# describe
SELECT to_timestamp('2000  +JUN', 'YYYY//MON')
--# describe
SELECT to_timestamp('2000 + JUN', 'YYYY MON')
--# describe
SELECT to_timestamp('2000 ++ JUN', 'YYYY  MON')
--# describe
SELECT to_timestamp('2000 + + JUN', 'YYYY  MON')
--# describe
SELECT to_timestamp('2000 + + JUN', 'YYYY   MON')
--# describe
SELECT to_timestamp('2000 -10', 'YYYY TZH')
--# describe
SELECT to_timestamp('2000 -10', 'YYYY  TZH')
--# describe
SELECT to_date('2011 12  18', 'YYYY MM DD')
--# describe
SELECT to_date('2011 12  18', 'YYYY MM  DD')
--# describe
SELECT to_date('2011 12  18', 'YYYY MM   DD')
--# describe
SELECT to_date('2011 12 18', 'YYYY  MM DD')
--# describe
SELECT to_date('2011  12 18', 'YYYY  MM DD')
--# describe
SELECT to_date('2011   12 18', 'YYYY  MM DD')
--# describe
SELECT to_date('2011 12 18', 'YYYYxMMxDD')
--# describe
SELECT to_date('2011x 12x 18', 'YYYYxMMxDD')
--# describe
SELECT to_date('2011 x12 x18', 'YYYYxMMxDD')
--# describe
SELECT to_timestamp('2005527', 'YYYYIWID')
--# describe
SELECT to_timestamp('19971', 'YYYYMMDD')
--# describe
SELECT to_timestamp('19971)24', 'YYYYMMDD')
--# describe
SELECT to_timestamp('Friday 1-January-1999', 'DY DD MON YYYY')
--# describe
SELECT to_timestamp('Fri 1-January-1999', 'DY DD MON YYYY')
--# describe
SELECT to_timestamp('Fri 1-Jan-1999', 'DY DD MON YYYY')
--# describe
SELECT to_timestamp('1997-11-Jan-16', 'YYYY-MM-Mon-DD')
--# describe
SELECT to_timestamp('199711xy', 'YYYYMMDD')
--# describe
SELECT to_timestamp('10000000000', 'FMYYYY')
--# describe
SELECT to_timestamp('2016-06-13 25:00:00', 'YYYY-MM-DD HH24:MI:SS')
--# describe
SELECT to_timestamp('2016-06-13 15:60:00', 'YYYY-MM-DD HH24:MI:SS')
--# describe
SELECT to_timestamp('2016-06-13 15:50:60', 'YYYY-MM-DD HH24:MI:SS')
--# describe
SELECT to_timestamp('2016-06-13 15:50:55', 'YYYY-MM-DD HH24:MI:SS')
--# describe
SELECT to_timestamp('2016-06-13 15:50:55', 'YYYY-MM-DD HH:MI:SS')
--# describe
SELECT to_timestamp('2016-13-01 15:50:55', 'YYYY-MM-DD HH24:MI:SS')
--# describe
SELECT to_timestamp('2016-02-30 15:50:55', 'YYYY-MM-DD HH24:MI:SS')
--# describe
SELECT to_timestamp('2016-02-29 15:50:55', 'YYYY-MM-DD HH24:MI:SS')
--# describe
SELECT to_timestamp('2015-02-29 15:50:55', 'YYYY-MM-DD HH24:MI:SS')
--# describe
SELECT to_timestamp('2015-02-11 86000', 'YYYY-MM-DD SSSS')
--# describe
SELECT to_timestamp('2015-02-11 86400', 'YYYY-MM-DD SSSS')
--# describe
SELECT to_timestamp('2015-02-11 86000', 'YYYY-MM-DD SSSSS')
--# describe
SELECT to_timestamp('2015-02-11 86400', 'YYYY-MM-DD SSSSS')
--# describe
SELECT to_date('2016-13-10', 'YYYY-MM-DD')
--# describe
SELECT to_date('2016-02-30', 'YYYY-MM-DD')
--# describe
SELECT to_date('2016-02-29', 'YYYY-MM-DD')
--# describe
SELECT to_date('2015-02-29', 'YYYY-MM-DD')
--# describe
SELECT to_date('2015 365', 'YYYY DDD')
--# describe
SELECT to_date('2015 366', 'YYYY DDD')
--# describe
SELECT to_date('2016 365', 'YYYY DDD')
--# describe
SELECT to_date('2016 366', 'YYYY DDD')
--# describe
SELECT to_date('2016 367', 'YYYY DDD')
--# describe
SELECT to_date('0000-02-01','YYYY-MM-DD')
--# describe
SELECT to_char('2012-12-12 12:00'::timestamptz, 'YYYY-MM-DD HH:MI:SS TZ')
--# describe
SELECT to_char('2012-12-12 12:00'::timestamptz, 'YYYY-MM-DD HH:MI:SS tz')
--# describe
SELECT '2012-12-12 12:00'::timestamptz
--# describe
SELECT '2012-12-12 12:00 America/New_York'::timestamptz
--# describe
SELECT to_char('2012-12-12 12:00'::timestamptz, 'YYYY-MM-DD HH:MI:SS TZ')
--# describe
SELECT to_char('2012-12-12 12:00'::timestamptz, 'YYYY-MM-DD SSSS')
--# describe
SELECT to_char('2012-12-12 12:00'::timestamptz, 'YYYY-MM-DD SSSSS')
--# describe
SELECT to_char('2012-12-12 12:00'::timestamptz, 'YYYY-MM-DD HH:MI:SS TZ')

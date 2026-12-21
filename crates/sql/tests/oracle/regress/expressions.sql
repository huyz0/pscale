-- Ported from PostgreSQL 17 src/test/regress/sql/expressions.sql (PostgreSQL
-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then
-- each query statement, described; 28 left out that use a psql
-- variable (0) or fail in Postgres only for an object of the suite
-- not ported.
CREATE TABLE CHAR_TBL(f1 char(4));
CREATE TABLE FLOAT8_TBL(f1 float8);
CREATE TABLE INT2_TBL(f1 int2);
CREATE TABLE INT4_TBL(f1 int4);
CREATE TABLE INT8_TBL(q1 int8, q2 int8);
CREATE TABLE TEXT_TBL (f1 text);
CREATE TABLE VARCHAR_TBL(f1 varchar(4));
create table numeric_tbl (f1 numeric(18,3), f2 numeric);
create table bpchar_tbl (f1 character(16) unique, f2 bpchar);
--# describe
SELECT date(now())::text = current_date::text
--# describe
SELECT now()::timetz::text = current_time::text
--# describe
SELECT now()::timetz(4)::text = current_time(4)::text
--# describe
SELECT now()::time::text = localtime::text
--# describe
SELECT now()::time(3)::text = localtime(3)::text
--# describe
SELECT current_timestamp = NOW()
--# describe
SELECT length(current_timestamp::text) >= length(current_timestamp(0)::text)
--# describe
SELECT now()::timestamp::text = localtimestamp::text
--# describe
SELECT current_time = current_time(7)
--# describe
SELECT current_timestamp = current_timestamp(7)
--# describe
SELECT localtime = localtime(7)
--# describe
SELECT localtimestamp = localtimestamp(7)
--# describe
SELECT current_catalog = current_database()
--# describe
SELECT current_schema
--# describe
SELECT current_schema
--# describe
SELECT current_schema
--# describe
select '(0,0)'::point in ('(0,0,0,0)'::box, point(0,0))

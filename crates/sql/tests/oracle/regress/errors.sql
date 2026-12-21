-- Ported from PostgreSQL 17 src/test/regress/sql/errors.sql (PostgreSQL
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
--# describe
select 1
--# describe
select
--# describe
select * from nonesuch
--# describe
select nonesuch from pg_database
--# describe
select distinct from pg_database
--# describe
select * from pg_database where nonesuch = pg_database.datname
--# describe
select * from pg_database where pg_database.datname = nonesuch
--# describe
select distinct on (foobar) * from pg_database
--# describe
select null from pg_database group by datname for update
--# describe
select null from pg_database group by grouping sets (()) for update
--# describe
delete from
--# describe
delete from nonesuch
--# describe
select 1/0
--# describe
select 1::int8/0
--# describe
select 1/0::int8
--# describe
select 1::int2/0
--# describe
select 1/0::int2
--# describe
select 1::numeric/0
--# describe
select 1/0::numeric
--# describe
select 1::float8/0
--# describe
select 1/0::float8
--# describe
select 1::float4/0
--# describe
select 1/0::float4
--# describe
INSERT INTO foo VALUES(123) foo
--# describe
INSERT INTO 123
VALUES(123)
--# describe
INSERT INTO foo
VALUES(123) 123

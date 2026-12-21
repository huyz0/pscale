-- Ported from PostgreSQL 17 src/test/regress/sql/select.sql (PostgreSQL
-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then
-- each query statement, described; 26 left out that use a psql
-- variable (0) or fail in Postgres only for an object of the suite
-- not ported.
CREATE TABLE CHAR_TBL(f1 char(4));
CREATE TABLE FLOAT8_TBL(f1 float8);
CREATE TABLE INT2_TBL(f1 int2);
CREATE TABLE INT4_TBL(f1 int4);
CREATE TABLE INT8_TBL(q1 int8, q2 int8);
CREATE TABLE TEXT_TBL (f1 text);
CREATE TABLE VARCHAR_TBL(f1 varchar(4));
CREATE TEMP TABLE nocols();
CREATE TEMP TABLE foo (f1 int);
--# describe
select foo from (select 1 offset 0) as foo
--# describe
select foo from (select null offset 0) as foo
--# describe
select foo from (select 'xyzzy',1,null offset 0) as foo
--# describe
VALUES (1,2), (3,4+4), (7,77.7)
--# describe
VALUES (1,2), (3,4+4), (7,77.7)
UNION ALL
SELECT 2+2, 57
UNION ALL
TABLE int8_tbl
--# describe
INSERT INTO nocols DEFAULT VALUES
--# describe
SELECT * FROM nocols n, LATERAL (VALUES(n.*)) v
--# describe
INSERT INTO foo VALUES (42),(3),(10),(7),(null),(null),(1)
--# describe
SELECT * FROM foo ORDER BY f1
--# describe
SELECT * FROM foo ORDER BY f1 ASC
--# describe
SELECT * FROM foo ORDER BY f1 NULLS FIRST
--# describe
SELECT * FROM foo ORDER BY f1 DESC
--# describe
SELECT * FROM foo ORDER BY f1 DESC NULLS LAST
--# describe
SELECT * FROM foo ORDER BY f1
--# describe
SELECT * FROM foo ORDER BY f1 NULLS FIRST
--# describe
SELECT * FROM foo ORDER BY f1 DESC
--# describe
SELECT * FROM foo ORDER BY f1 DESC NULLS LAST
--# describe
SELECT * FROM foo ORDER BY f1
--# describe
SELECT * FROM foo ORDER BY f1 NULLS FIRST
--# describe
SELECT * FROM foo ORDER BY f1 DESC
--# describe
SELECT * FROM foo ORDER BY f1 DESC NULLS LAST
--# describe
SELECT * FROM foo ORDER BY f1
--# describe
SELECT * FROM foo ORDER BY f1 NULLS FIRST
--# describe
SELECT * FROM foo ORDER BY f1 DESC
--# describe
SELECT * FROM foo ORDER BY f1 DESC NULLS LAST
--# describe
SELECT 1 AS x ORDER BY x
--# describe
select * from (values (2),(null),(1)) v(k) where k = k order by k
--# describe
select * from (values (2),(null),(1)) v(k) where k = k

-- Ported from PostgreSQL 17 src/test/regress/sql/select_distinct.sql (PostgreSQL
-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then
-- each query statement, described; 12 left out that use a psql
-- variable (0) or fail in Postgres only for an object of the suite
-- not ported.
CREATE TABLE CHAR_TBL(f1 char(4));
CREATE TABLE FLOAT8_TBL(f1 float8);
CREATE TABLE INT2_TBL(f1 int2);
CREATE TABLE INT4_TBL(f1 int4);
CREATE TABLE INT8_TBL(q1 int8, q2 int8);
CREATE TABLE TEXT_TBL (f1 text);
CREATE TABLE VARCHAR_TBL(f1 varchar(4));
CREATE TEMP TABLE disttable (f1 integer);
--# describe
INSERT INTO DISTTABLE VALUES(1)
--# describe
INSERT INTO DISTTABLE VALUES(2)
--# describe
INSERT INTO DISTTABLE VALUES(3)
--# describe
INSERT INTO DISTTABLE VALUES(NULL)
--# describe
SELECT f1, f1 IS DISTINCT FROM 2 as "not 2" FROM disttable
--# describe
SELECT f1, f1 IS DISTINCT FROM NULL as "not null" FROM disttable
--# describe
SELECT f1, f1 IS DISTINCT FROM f1 as "false" FROM disttable
--# describe
SELECT f1, f1 IS DISTINCT FROM f1+1 as "not null" FROM disttable
--# describe
SELECT 1 IS DISTINCT FROM 2 as "yes"
--# describe
SELECT 2 IS DISTINCT FROM 2 as "no"
--# describe
SELECT 2 IS DISTINCT FROM null as "yes"
--# describe
SELECT null IS DISTINCT FROM null as "no"
--# describe
SELECT 1 IS NOT DISTINCT FROM 2 as "no"
--# describe
SELECT 2 IS NOT DISTINCT FROM 2 as "yes"
--# describe
SELECT 2 IS NOT DISTINCT FROM null as "no"
--# describe
SELECT null IS NOT DISTINCT FROM null as "yes"

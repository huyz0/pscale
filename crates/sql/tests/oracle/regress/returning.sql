-- Ported from PostgreSQL 17 src/test/regress/sql/returning.sql (PostgreSQL
-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then
-- each query statement, described; 54 left out that use a psql
-- variable (0) or fail in Postgres only for an object of the suite
-- not ported.
CREATE TABLE CHAR_TBL(f1 char(4));
CREATE TABLE FLOAT8_TBL(f1 float8);
CREATE TABLE INT2_TBL(f1 int2);
CREATE TABLE INT4_TBL(f1 int4);
CREATE TABLE INT8_TBL(q1 int8, q2 int8);
CREATE TABLE TEXT_TBL (f1 text);
CREATE TABLE VARCHAR_TBL(f1 varchar(4));
CREATE TEMP TABLE joinme (f2j text, other int);
--# describe
INSERT INTO joinme VALUES('more', 12345)
--# describe
INSERT INTO joinme VALUES('zoo2', 54321)
--# describe
INSERT INTO joinme VALUES('other', 0)

-- Ported from PostgreSQL 17 src/test/regress/sql/varchar.sql (PostgreSQL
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
INSERT INTO VARCHAR_TBL (f1) VALUES ('a')
--# describe
INSERT INTO VARCHAR_TBL (f1) VALUES ('A')
--# describe
INSERT INTO VARCHAR_TBL (f1) VALUES ('1')
--# describe
INSERT INTO VARCHAR_TBL (f1) VALUES (2)
--# describe
INSERT INTO VARCHAR_TBL (f1) VALUES ('3')
--# describe
INSERT INTO VARCHAR_TBL (f1) VALUES ('')
--# describe
INSERT INTO VARCHAR_TBL (f1) VALUES ('cd')
--# describe
INSERT INTO VARCHAR_TBL (f1) VALUES ('c     ')
--# describe
SELECT * FROM VARCHAR_TBL
--# describe
SELECT c.*
   FROM VARCHAR_TBL c
   WHERE c.f1 <> 'a'
--# describe
SELECT c.*
   FROM VARCHAR_TBL c
   WHERE c.f1 = 'a'
--# describe
SELECT c.*
   FROM VARCHAR_TBL c
   WHERE c.f1 < 'a'
--# describe
SELECT c.*
   FROM VARCHAR_TBL c
   WHERE c.f1 <= 'a'
--# describe
SELECT c.*
   FROM VARCHAR_TBL c
   WHERE c.f1 > 'a'
--# describe
SELECT c.*
   FROM VARCHAR_TBL c
   WHERE c.f1 >= 'a'
--# describe
INSERT INTO VARCHAR_TBL (f1) VALUES ('abcde')
--# describe
SELECT * FROM VARCHAR_TBL
--# describe
SELECT pg_input_is_valid('abcd  ', 'varchar(4)')
--# describe
SELECT pg_input_is_valid('abcde', 'varchar(4)')
--# describe
SELECT * FROM pg_input_error_info('abcde', 'varchar(4)')

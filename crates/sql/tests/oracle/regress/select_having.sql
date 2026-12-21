-- Ported from PostgreSQL 17 src/test/regress/sql/select_having.sql (PostgreSQL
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
CREATE TABLE test_having (a int, b int, c char(8), d char);
--# describe
INSERT INTO test_having VALUES (0, 1, 'XXXX', 'A')
--# describe
INSERT INTO test_having VALUES (1, 2, 'AAAA', 'b')
--# describe
INSERT INTO test_having VALUES (2, 2, 'AAAA', 'c')
--# describe
INSERT INTO test_having VALUES (3, 3, 'BBBB', 'D')
--# describe
INSERT INTO test_having VALUES (4, 3, 'BBBB', 'e')
--# describe
INSERT INTO test_having VALUES (5, 3, 'bbbb', 'F')
--# describe
INSERT INTO test_having VALUES (6, 4, 'cccc', 'g')
--# describe
INSERT INTO test_having VALUES (7, 4, 'cccc', 'h')
--# describe
INSERT INTO test_having VALUES (8, 4, 'CCCC', 'I')
--# describe
INSERT INTO test_having VALUES (9, 4, 'CCCC', 'j')
--# describe
SELECT b, c FROM test_having
	GROUP BY b, c HAVING count(*) = 1 ORDER BY b, c
--# describe
SELECT b, c FROM test_having
	GROUP BY b, c HAVING b = 3 ORDER BY b, c
--# describe
SELECT lower(c), count(c) FROM test_having
	GROUP BY lower(c) HAVING count(*) > 2 OR min(a) = max(a)
	ORDER BY lower(c)
--# describe
SELECT c, max(a) FROM test_having
	GROUP BY c HAVING count(*) > 2 OR min(a) = max(a)
	ORDER BY c
--# describe
SELECT min(a), max(a) FROM test_having HAVING min(a) = max(a)
--# describe
SELECT min(a), max(a) FROM test_having HAVING min(a) < max(a)
--# describe
SELECT a FROM test_having HAVING min(a) < max(a)
--# describe
SELECT 1 AS one FROM test_having HAVING a > 1
--# describe
SELECT 1 AS one FROM test_having HAVING 1 > 2
--# describe
SELECT 1 AS one FROM test_having HAVING 1 < 2
--# describe
SELECT 1 AS one FROM test_having WHERE 1/a = 1 HAVING 1 < 2

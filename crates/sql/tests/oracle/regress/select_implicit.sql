-- Ported from PostgreSQL 17 src/test/regress/sql/select_implicit.sql (PostgreSQL
-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then
-- each query statement, described; 2 left out that use a psql
-- variable (0) or fail in Postgres only for an object of the suite
-- not ported.
CREATE TABLE CHAR_TBL(f1 char(4));
CREATE TABLE FLOAT8_TBL(f1 float8);
CREATE TABLE INT2_TBL(f1 int2);
CREATE TABLE INT4_TBL(f1 int4);
CREATE TABLE INT8_TBL(q1 int8, q2 int8);
CREATE TABLE TEXT_TBL (f1 text);
CREATE TABLE VARCHAR_TBL(f1 varchar(4));
CREATE TABLE test_missing_target (a int, b int, c char(8), d char);
--# describe
INSERT INTO test_missing_target VALUES (0, 1, 'XXXX', 'A')
--# describe
INSERT INTO test_missing_target VALUES (1, 2, 'ABAB', 'b')
--# describe
INSERT INTO test_missing_target VALUES (2, 2, 'ABAB', 'c')
--# describe
INSERT INTO test_missing_target VALUES (3, 3, 'BBBB', 'D')
--# describe
INSERT INTO test_missing_target VALUES (4, 3, 'BBBB', 'e')
--# describe
INSERT INTO test_missing_target VALUES (5, 3, 'bbbb', 'F')
--# describe
INSERT INTO test_missing_target VALUES (6, 4, 'cccc', 'g')
--# describe
INSERT INTO test_missing_target VALUES (7, 4, 'cccc', 'h')
--# describe
INSERT INTO test_missing_target VALUES (8, 4, 'CCCC', 'I')
--# describe
INSERT INTO test_missing_target VALUES (9, 4, 'CCCC', 'j')
--# describe
SELECT c, count(*) FROM test_missing_target GROUP BY test_missing_target.c ORDER BY c
--# describe
SELECT count(*) FROM test_missing_target GROUP BY test_missing_target.c ORDER BY c
--# describe
SELECT count(*) FROM test_missing_target GROUP BY a ORDER BY b
--# describe
SELECT count(*) FROM test_missing_target GROUP BY b ORDER BY b
--# describe
SELECT test_missing_target.b, count(*)
  FROM test_missing_target GROUP BY b ORDER BY b
--# describe
SELECT c FROM test_missing_target ORDER BY a
--# describe
SELECT count(*) FROM test_missing_target GROUP BY b ORDER BY b desc
--# describe
SELECT count(*) FROM test_missing_target ORDER BY 1 desc
--# describe
SELECT c, count(*) FROM test_missing_target GROUP BY 1 ORDER BY 1
--# describe
SELECT c, count(*) FROM test_missing_target GROUP BY 3
--# describe
SELECT count(*) FROM test_missing_target x, test_missing_target y
	WHERE x.a = y.a
	GROUP BY b ORDER BY b
--# describe
SELECT a, a FROM test_missing_target
	ORDER BY a
--# describe
SELECT a/2, a/2 FROM test_missing_target
	ORDER BY a/2
--# describe
SELECT a/2, a/2 FROM test_missing_target
	GROUP BY a/2 ORDER BY a/2
--# describe
SELECT x.b, count(*) FROM test_missing_target x, test_missing_target y
	WHERE x.a = y.a
	GROUP BY x.b ORDER BY x.b
--# describe
SELECT count(*) FROM test_missing_target x, test_missing_target y
	WHERE x.a = y.a
	GROUP BY x.b ORDER BY x.b
--# describe
SELECT a%2, count(b) FROM test_missing_target
GROUP BY test_missing_target.a%2
ORDER BY test_missing_target.a%2
--# describe
SELECT count(c) FROM test_missing_target
GROUP BY lower(test_missing_target.c)
ORDER BY lower(test_missing_target.c)
--# describe
SELECT count(a) FROM test_missing_target GROUP BY a ORDER BY b
--# describe
SELECT count(b) FROM test_missing_target GROUP BY b/2 ORDER BY b/2
--# describe
SELECT lower(test_missing_target.c), count(c)
  FROM test_missing_target GROUP BY lower(c) ORDER BY lower(c)
--# describe
SELECT a FROM test_missing_target ORDER BY upper(d)
--# describe
SELECT count(b) FROM test_missing_target
	GROUP BY (b + 1) / 2 ORDER BY (b + 1) / 2 desc
--# describe
SELECT count(x.a) FROM test_missing_target x, test_missing_target y
	WHERE x.a = y.a
	GROUP BY b/2 ORDER BY b/2
--# describe
SELECT x.b/2, count(x.b) FROM test_missing_target x, test_missing_target y
	WHERE x.a = y.a
	GROUP BY x.b/2 ORDER BY x.b/2
--# describe
SELECT count(b) FROM test_missing_target x, test_missing_target y
	WHERE x.a = y.a
	GROUP BY x.b/2

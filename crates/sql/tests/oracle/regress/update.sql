-- Ported from PostgreSQL 17 src/test/regress/sql/update.sql (PostgreSQL
-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then
-- each query statement, described; 66 left out that use a psql
-- variable (0) or fail in Postgres only for an object of the suite
-- not ported.
CREATE TABLE CHAR_TBL(f1 char(4));
CREATE TABLE FLOAT8_TBL(f1 float8);
CREATE TABLE INT2_TBL(f1 int2);
CREATE TABLE INT4_TBL(f1 int4);
CREATE TABLE INT8_TBL(q1 int8, q2 int8);
CREATE TABLE TEXT_TBL (f1 text);
CREATE TABLE VARCHAR_TBL(f1 varchar(4));
CREATE TABLE update_test (
    a   INT DEFAULT 10,
    b   INT,
    c   TEXT
);
CREATE TABLE upsert_test (
    a   INT PRIMARY KEY,
    b   TEXT
);
CREATE TABLE upsert_test_2 (b TEXT, a INT PRIMARY KEY);
CREATE TABLE part_b_20_b_30 (e varchar, c numeric, a text, b bigint, d int);
CREATE TABLE part_c_1_100 (e varchar, d int, c numeric, b bigint, a text);
CREATE TABLE mintab(c1 int);
CREATE TABLE sub_part1(b int, c int8, a numeric);
CREATE TABLE sub_part2(b int, c int8, a numeric);
CREATE TABLE list_part1(a numeric, b int, c int8);
CREATE TABLE non_parted (id int);
--# describe
INSERT INTO update_test VALUES (5, 10, 'foo')
--# describe
INSERT INTO update_test(b, a) VALUES (15, 10)
--# describe
SELECT * FROM update_test
--# describe
UPDATE update_test SET a = DEFAULT, b = DEFAULT
--# describe
SELECT * FROM update_test
--# describe
UPDATE update_test AS t SET b = 10 WHERE t.a = 10
--# describe
SELECT * FROM update_test
--# describe
UPDATE update_test t SET b = t.b + 10 WHERE t.a = 10
--# describe
SELECT * FROM update_test
--# describe
UPDATE update_test t SET t.b = t.b + 10 WHERE t.a = 10
--# describe
UPDATE update_test SET a=v.i FROM (VALUES(100, 20)) AS v(i, j)
  WHERE update_test.b = v.j
--# describe
SELECT * FROM update_test
--# describe
UPDATE update_test SET a = v.* FROM (VALUES(100, 20)) AS v(i, j)
  WHERE update_test.b = v.j
--# describe
INSERT INTO update_test SELECT a,b+1,c FROM update_test
--# describe
SELECT * FROM update_test
--# describe
UPDATE update_test SET (c,b,a) = ('bugle', b+11, DEFAULT) WHERE c = 'foo'
--# describe
SELECT * FROM update_test
--# describe
UPDATE update_test SET (c,b) = ('car', a+b), a = a + 1 WHERE a = 10
--# describe
SELECT * FROM update_test
--# describe
UPDATE update_test SET (c,b) = ('car', a+b), b = a + 1 WHERE a = 10
--# describe
UPDATE update_test
  SET (b,a) = (select a,b from update_test where b = 41 and c = 'car')
  WHERE a = 100 AND b = 20
--# describe
SELECT * FROM update_test
--# describe
UPDATE update_test o
  SET (b,a) = (select a+1,b from update_test i
               where i.a=o.a and i.b=o.b and i.c is not distinct from o.c)
--# describe
SELECT * FROM update_test
--# describe
UPDATE update_test SET (b,a) = (select a+1,b from update_test)
--# describe
UPDATE update_test SET (b,a) = (select a+1,b from update_test where a = 1000)
  WHERE a = 11
--# describe
SELECT * FROM update_test
--# describe
UPDATE update_test SET (a,b) = ROW(v.*) FROM (VALUES(21, 100)) AS v(i, j)
  WHERE update_test.a = v.i
--# describe
UPDATE update_test SET (a,b) = (v.*) FROM (VALUES(21, 101)) AS v(i, j)
  WHERE update_test.a = v.i
--# describe
UPDATE update_test AS t SET b = update_test.b + 10 WHERE t.a = 10
--# describe
UPDATE update_test SET c = repeat('x', 10000) WHERE c = 'car'
--# describe
SELECT a, b, char_length(c) FROM update_test
--# describe
UPDATE update_test t
  SET (a, b) = (SELECT b, a FROM update_test s WHERE s.a = t.a)
  WHERE CURRENT_USER = SESSION_USER
--# describe
SELECT a, b, char_length(c) FROM update_test
--# describe
INSERT INTO upsert_test VALUES(1, 'Boo'), (3, 'Zoo')
--# describe
WITH aaa AS (SELECT 1 AS a, 'Foo' AS b) INSERT INTO upsert_test
  VALUES (1, 'Bar') ON CONFLICT(a)
  DO UPDATE SET (b, a) = (SELECT b, a FROM aaa) RETURNING *
--# describe
INSERT INTO upsert_test VALUES (1, 'Baz'), (3, 'Zaz') ON CONFLICT(a)
  DO UPDATE SET (b, a) = (SELECT b || ', Correlated', a from upsert_test i WHERE i.a = upsert_test.a)
  RETURNING *
--# describe
INSERT INTO upsert_test VALUES (1, 'Bat'), (3, 'Zot') ON CONFLICT(a)
  DO UPDATE SET (b, a) = (SELECT b || ', Excluded', a from upsert_test i WHERE i.a = excluded.a)
  RETURNING *
--# describe
INSERT INTO upsert_test VALUES (2, 'Beeble') ON CONFLICT(a)
  DO UPDATE SET (b, a) = (SELECT b || ', Excluded', a from upsert_test i WHERE i.a = excluded.a)
  RETURNING tableoid::regclass, xmin = pg_current_xact_id()::xid AS xmin_correct, xmax = 0 AS xmax_correct
--# describe
INSERT INTO upsert_test VALUES (2, 'Brox') ON CONFLICT(a)
  DO UPDATE SET (b, a) = (SELECT b || ', Excluded', a from upsert_test i WHERE i.a = excluded.a)
  RETURNING tableoid::regclass, xmin = pg_current_xact_id()::xid AS xmin_correct, xmax = pg_current_xact_id()::xid AS xmax_correct
--# describe
INSERT INTO upsert_test VALUES(1, 'Boo'), (2, 'Zoo')
--# describe
WITH aaa AS (SELECT 1 AS a, 'Foo' AS b) INSERT INTO upsert_test
  VALUES (1, 'Bar') ON CONFLICT(a)
  DO UPDATE SET (b, a) = (SELECT b, a FROM aaa) RETURNING *
--# describe
WITH aaa AS (SELECT 1 AS ctea, ' Foo' AS cteb) INSERT INTO upsert_test
  VALUES (1, 'Bar'), (2, 'Baz') ON CONFLICT(a)
  DO UPDATE SET (b, a) = (SELECT upsert_test.b||cteb, upsert_test.a FROM aaa) RETURNING *
--# describe
UPDATE part_c_1_100 set c = c + 20 WHERE c = 98
--# describe
INSERT into mintab VALUES (120)
--# describe
INSERT into list_part1 VALUES ('a', 1)
--# describe
INSERT into non_parted VALUES (1), (1), (1), (2), (2), (2), (3), (3), (3)

-- Ported from PostgreSQL 17 src/test/regress/sql/join.sql (PostgreSQL
-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then
-- each query statement, described; 63 left out that use a psql
-- variable (0) or fail in Postgres only for an object of the suite
-- not ported.
CREATE TABLE CHAR_TBL(f1 char(4));
CREATE TABLE FLOAT8_TBL(f1 float8);
CREATE TABLE INT2_TBL(f1 int2);
CREATE TABLE INT4_TBL(f1 int4);
CREATE TABLE INT8_TBL(q1 int8, q2 int8);
CREATE TABLE TEXT_TBL (f1 text);
CREATE TABLE VARCHAR_TBL(f1 varchar(4));
CREATE TABLE J1_TBL (
  i integer,
  j integer,
  t text
);
CREATE TABLE J2_TBL (
  i integer,
  k integer
);
create temp table onerow();
CREATE TABLE t1 (name TEXT, n INTEGER);
CREATE TABLE t2 (name TEXT, n INTEGER);
CREATE TABLE t3 (name TEXT, n INTEGER);
create temp table x (x1 int, x2 int);
create temp table y (y1 int, y2 int);
CREATE TEMP TABLE tt1 ( tt1_id int4, joincol int4 );
CREATE TEMP TABLE tt2 ( tt2_id int4, joincol int4 );
create temp table tbl_ra(a int unique, b int);
create temp table tt3(f1 int, f2 text);
create temp table tt4(f1 int);
create temp table tbl_anti_pk (a int primary key);
create temp table tt4x(c1 int, c2 int, c3 int);
create temp table tt5(f1 int, f2 int);
create temp table tt6(f1 int, f2 int);
create temp table xx (pkxx int);
create temp table yy (pkyy int, pkxx int);
create temp table zt1 (f1 int primary key);
create temp table zt2 (f2 int primary key);
create temp table zt3 (f3 int primary key);
create temp table a (i integer);
create temp table b (x integer, y integer);
create temp table c (
     name char not null,
     a char,
     constraint c_pk primary key (name)
);
create temp table nt1 (
  id int primary key,
  a1 boolean,
  a2 boolean
);
create temp table t_append (a int not null, b int);
create temp table t (a int unique);
CREATE TEMP TABLE d (a int, b int);
CREATE TEMP TABLE parted_b (id int PRIMARY KEY) partition by range(id);
create temp table parent (k int primary key, pd int);
create temp table child (k int unique, cd int);
create temp table innertab (id int8 primary key, dat1 int8);
create temp table uniquetbl (f1 text unique);
create temp table items (id text, owner text);
create temp table follows (item_id text, user_id text,
                           unique (user_id, item_id));
create temp table parttbl (a integer primary key) partition by range (a);
create table join_ut1 (a int, b int, c varchar);
create table fkest (x integer, x10 integer, x10b integer, x100 integer);
create table fkest1 (a int, b int, primary key(a,b));
create table j1 (id int primary key);
create table j2 (id int primary key);
create table j3 (id int);
CREATE TABLE group_tbl (a INT, b INT);
--# describe
INSERT INTO J1_TBL VALUES (1, 4, 'one')
--# describe
INSERT INTO J1_TBL VALUES (2, 3, 'two')
--# describe
INSERT INTO J1_TBL VALUES (3, 2, 'three')
--# describe
INSERT INTO J1_TBL VALUES (4, 1, 'four')
--# describe
INSERT INTO J1_TBL VALUES (5, 0, 'five')
--# describe
INSERT INTO J1_TBL VALUES (6, 6, 'six')
--# describe
INSERT INTO J1_TBL VALUES (7, 7, 'seven')
--# describe
INSERT INTO J1_TBL VALUES (8, 8, 'eight')
--# describe
INSERT INTO J1_TBL VALUES (0, NULL, 'zero')
--# describe
INSERT INTO J1_TBL VALUES (NULL, NULL, 'null')
--# describe
INSERT INTO J1_TBL VALUES (NULL, 0, 'zero')
--# describe
INSERT INTO J2_TBL VALUES (1, -1)
--# describe
INSERT INTO J2_TBL VALUES (2, 2)
--# describe
INSERT INTO J2_TBL VALUES (3, -3)
--# describe
INSERT INTO J2_TBL VALUES (2, 4)
--# describe
INSERT INTO J2_TBL VALUES (5, -5)
--# describe
INSERT INTO J2_TBL VALUES (5, -5)
--# describe
INSERT INTO J2_TBL VALUES (0, NULL)
--# describe
INSERT INTO J2_TBL VALUES (NULL, NULL)
--# describe
INSERT INTO J2_TBL VALUES (NULL, 0)
--# describe
insert into onerow default values
--# describe
SELECT *
  FROM J1_TBL AS tx
--# describe
SELECT *
  FROM J1_TBL tx
--# describe
SELECT *
  FROM J1_TBL AS t1 (a, b, c)
--# describe
SELECT *
  FROM J1_TBL t1 (a, b, c)
--# describe
SELECT *
  FROM J1_TBL t1 (a, b, c), J2_TBL t2 (d, e)
--# describe
SELECT t1.a, t2.e
  FROM J1_TBL t1 (a, b, c), J2_TBL t2 (d, e)
  WHERE t1.a = t2.d
--# describe
SELECT *
  FROM J1_TBL CROSS JOIN J2_TBL
--# describe
SELECT i, k, t
  FROM J1_TBL CROSS JOIN J2_TBL
--# describe
SELECT t1.i, k, t
  FROM J1_TBL t1 CROSS JOIN J2_TBL t2
--# describe
SELECT ii, tt, kk
  FROM (J1_TBL CROSS JOIN J2_TBL)
    AS tx (ii, jj, tt, ii2, kk)
--# describe
SELECT tx.ii, tx.jj, tx.kk
  FROM (J1_TBL t1 (a, b, c) CROSS JOIN J2_TBL t2 (d, e))
    AS tx (ii, jj, tt, ii2, kk)
--# describe
SELECT *
  FROM J1_TBL CROSS JOIN J2_TBL a CROSS JOIN J2_TBL b
--# describe
SELECT *
  FROM J1_TBL INNER JOIN J2_TBL USING (i)
--# describe
SELECT *
  FROM J1_TBL JOIN J2_TBL USING (i)
--# describe
SELECT *
  FROM J1_TBL t1 (a, b, c) JOIN J2_TBL t2 (a, d) USING (a)
  ORDER BY a, d
--# describe
SELECT *
  FROM J1_TBL t1 (a, b, c) JOIN J2_TBL t2 (a, b) USING (b)
  ORDER BY b, t1.a
--# describe
SELECT * FROM J1_TBL JOIN J2_TBL USING (i) WHERE J1_TBL.t = 'one'
--# describe
SELECT * FROM J1_TBL JOIN J2_TBL USING (i) AS x WHERE J1_TBL.t = 'one'
--# describe
SELECT * FROM (J1_TBL JOIN J2_TBL USING (i)) AS x WHERE J1_TBL.t = 'one'
--# describe
SELECT * FROM J1_TBL JOIN J2_TBL USING (i) AS x WHERE x.i = 1
--# describe
SELECT * FROM J1_TBL JOIN J2_TBL USING (i) AS x WHERE x.t = 'one'
--# describe
SELECT * FROM (J1_TBL JOIN J2_TBL USING (i) AS x) AS xx WHERE x.i = 1
--# describe
SELECT * FROM J1_TBL a1 JOIN J2_TBL a2 USING (i) AS a1
--# describe
SELECT x.* FROM J1_TBL JOIN J2_TBL USING (i) AS x WHERE J1_TBL.t = 'one'
--# describe
SELECT ROW(x.*) FROM J1_TBL JOIN J2_TBL USING (i) AS x WHERE J1_TBL.t = 'one'
--# describe
SELECT row_to_json(x.*) FROM J1_TBL JOIN J2_TBL USING (i) AS x WHERE J1_TBL.t = 'one'
--# describe
SELECT *
  FROM J1_TBL NATURAL JOIN J2_TBL
--# describe
SELECT *
  FROM J1_TBL t1 (a, b, c) NATURAL JOIN J2_TBL t2 (a, d)
--# describe
SELECT *
  FROM J1_TBL t1 (a, b, c) NATURAL JOIN J2_TBL t2 (d, a)
--# describe
SELECT *
  FROM J1_TBL t1 (a, b) NATURAL JOIN J2_TBL t2 (a)
--# describe
SELECT *
  FROM J1_TBL JOIN J2_TBL ON (J1_TBL.i = J2_TBL.i)
--# describe
SELECT *
  FROM J1_TBL JOIN J2_TBL ON (J1_TBL.i = J2_TBL.k)
--# describe
SELECT *
  FROM J1_TBL JOIN J2_TBL ON (J1_TBL.i <= J2_TBL.k)
--# describe
SELECT *
  FROM J1_TBL LEFT OUTER JOIN J2_TBL USING (i)
  ORDER BY i, k, t
--# describe
SELECT *
  FROM J1_TBL LEFT JOIN J2_TBL USING (i)
  ORDER BY i, k, t
--# describe
SELECT *
  FROM J1_TBL RIGHT OUTER JOIN J2_TBL USING (i)
--# describe
SELECT *
  FROM J1_TBL RIGHT JOIN J2_TBL USING (i)
--# describe
SELECT *
  FROM J1_TBL FULL OUTER JOIN J2_TBL USING (i)
  ORDER BY i, k, t
--# describe
SELECT *
  FROM J1_TBL FULL JOIN J2_TBL USING (i)
  ORDER BY i, k, t
--# describe
SELECT *
  FROM J1_TBL LEFT JOIN J2_TBL USING (i) WHERE (k = 1)
--# describe
SELECT *
  FROM J1_TBL LEFT JOIN J2_TBL USING (i) WHERE (i = 1)
--# describe
INSERT INTO t1 VALUES ( 'bb', 11 )
--# describe
INSERT INTO t2 VALUES ( 'bb', 12 )
--# describe
INSERT INTO t2 VALUES ( 'cc', 22 )
--# describe
INSERT INTO t2 VALUES ( 'ee', 42 )
--# describe
INSERT INTO t3 VALUES ( 'bb', 13 )
--# describe
INSERT INTO t3 VALUES ( 'cc', 23 )
--# describe
INSERT INTO t3 VALUES ( 'dd', 33 )
--# describe
SELECT * FROM t1 FULL JOIN t2 USING (name) FULL JOIN t3 USING (name)
--# describe
SELECT * FROM
(SELECT * FROM t2) as s2
INNER JOIN
(SELECT * FROM t3) s3
USING (name)
--# describe
SELECT * FROM
(SELECT * FROM t2) as s2
LEFT JOIN
(SELECT * FROM t3) s3
USING (name)
--# describe
SELECT * FROM
(SELECT * FROM t2) as s2
FULL JOIN
(SELECT * FROM t3) s3
USING (name)
--# describe
SELECT * FROM
(SELECT name, n as s2_n, 2 as s2_2 FROM t2) as s2
NATURAL INNER JOIN
(SELECT name, n as s3_n, 3 as s3_2 FROM t3) s3
--# describe
SELECT * FROM
(SELECT name, n as s2_n, 2 as s2_2 FROM t2) as s2
NATURAL LEFT JOIN
(SELECT name, n as s3_n, 3 as s3_2 FROM t3) s3
--# describe
SELECT * FROM
(SELECT name, n as s2_n, 2 as s2_2 FROM t2) as s2
NATURAL FULL JOIN
(SELECT name, n as s3_n, 3 as s3_2 FROM t3) s3
--# describe
SELECT * FROM
(SELECT name, n as s1_n, 1 as s1_1 FROM t1) as s1
NATURAL INNER JOIN
(SELECT name, n as s2_n, 2 as s2_2 FROM t2) as s2
NATURAL INNER JOIN
(SELECT name, n as s3_n, 3 as s3_2 FROM t3) s3
--# describe
SELECT * FROM
(SELECT name, n as s1_n, 1 as s1_1 FROM t1) as s1
NATURAL FULL JOIN
(SELECT name, n as s2_n, 2 as s2_2 FROM t2) as s2
NATURAL FULL JOIN
(SELECT name, n as s3_n, 3 as s3_2 FROM t3) s3
--# describe
SELECT * FROM
(SELECT name, n as s1_n FROM t1) as s1
NATURAL FULL JOIN
  (SELECT * FROM
    (SELECT name, n as s2_n FROM t2) as s2
    NATURAL FULL JOIN
    (SELECT name, n as s3_n FROM t3) as s3
  ) ss2
--# describe
SELECT * FROM
(SELECT name, n as s1_n FROM t1) as s1
NATURAL FULL JOIN
  (SELECT * FROM
    (SELECT name, n as s2_n, 2 as s2_2 FROM t2) as s2
    NATURAL FULL JOIN
    (SELECT name, n as s3_n FROM t3) as s3
  ) ss2
--# describe
SELECT * FROM
  (SELECT name, n as s1_n FROM t1) as s1
FULL JOIN
  (SELECT name, 2 as s2_n FROM t2) as s2
ON (s1_n = s2_n)
--# describe
insert into x values (1,11)
--# describe
insert into x values (2,22)
--# describe
insert into x values (3,null)
--# describe
insert into x values (4,44)
--# describe
insert into x values (5,null)
--# describe
insert into y values (1,111)
--# describe
insert into y values (2,222)
--# describe
insert into y values (3,333)
--# describe
insert into y values (4,null)
--# describe
select * from x
--# describe
select * from y
--# describe
select * from x left join y on (x1 = y1 and x2 is not null)
--# describe
select * from x left join y on (x1 = y1 and y2 is not null)
--# describe
select * from (x left join y on (x1 = y1)) left join x xx(xx1,xx2)
on (x1 = xx1)
--# describe
select * from (x left join y on (x1 = y1)) left join x xx(xx1,xx2)
on (x1 = xx1 and x2 is not null)
--# describe
select * from (x left join y on (x1 = y1)) left join x xx(xx1,xx2)
on (x1 = xx1 and y2 is not null)
--# describe
select * from (x left join y on (x1 = y1)) left join x xx(xx1,xx2)
on (x1 = xx1 and xx2 is not null)
--# describe
select * from (x left join y on (x1 = y1)) left join x xx(xx1,xx2)
on (x1 = xx1) where (x2 is not null)
--# describe
select * from (x left join y on (x1 = y1)) left join x xx(xx1,xx2)
on (x1 = xx1) where (y2 is not null)
--# describe
select * from (x left join y on (x1 = y1)) left join x xx(xx1,xx2)
on (x1 = xx1) where (xx2 is not null)
--# describe
select * from int8_tbl i1 left join (int8_tbl i2 join
  (select 123 as x) ss on i2.q1 = x) on i1.q2 = i2.q2
order by 1, 2
--# describe
select t1.f1
from int4_tbl t1, int4_tbl t2
  left join int4_tbl t3 on t3.f1 > 0
  left join int4_tbl t4 on t3.f1 > 1
where t4.f1 is null
--# describe
select * from
  j1_tbl full join
  (select * from j2_tbl order by j2_tbl.i desc, j2_tbl.k asc) j2_tbl
  on j1_tbl.i = j2_tbl.i and j1_tbl.i = j2_tbl.k
--# describe
INSERT INTO t1 VALUES (5, 10)
--# describe
INSERT INTO t1 VALUES (15, 20)
--# describe
INSERT INTO t1 VALUES (100, 100)
--# describe
INSERT INTO t1 VALUES (200, 1000)
--# describe
INSERT INTO t2 VALUES (200, 2000)
--# describe
INSERT INTO t3 VALUES (5, 20)
--# describe
INSERT INTO t3 VALUES (6, 7)
--# describe
INSERT INTO t3 VALUES (7, 8)
--# describe
INSERT INTO t3 VALUES (500, 100)
--# describe
DELETE FROM t3 USING t1 table1 WHERE t3.x = table1.a
--# describe
SELECT * FROM t3
--# describe
DELETE FROM t3 USING t1 JOIN t2 USING (a) WHERE t3.x > t1.a
--# describe
SELECT * FROM t3
--# describe
DELETE FROM t3 USING t3 t3_other WHERE t3.x = t3_other.x AND t3.y = t3_other.y
--# describe
SELECT * FROM t3
--# describe
select * from t1 left join t2 on (t1.a = t2.a)
--# describe
select t1.x from t1 join t3 on (t1.a = t3.x)
--# describe
select t1.*, t2.*, unnamed_join.* from
  t1 join t2 on (t1.a = t2.a), t3 as unnamed_join
  for update of unnamed_join
--# describe
select foo.*, unnamed_join.* from
  t1 join t2 using (a) as foo, t3 as unnamed_join
  for update of unnamed_join
--# describe
select foo.*, unnamed_join.* from
  t1 join t2 using (a) as foo, t3 as unnamed_join
  for update of foo
--# describe
select bar.*, unnamed_join.* from
  (t1 join t2 using (a) as foo) as bar, t3 as unnamed_join
  for update of foo
--# describe
select bar.*, unnamed_join.* from
  (t1 join t2 using (a) as foo) as bar, t3 as unnamed_join
  for update of bar
--# describe
INSERT INTO tt1 VALUES (1, 11)
--# describe
INSERT INTO tt1 VALUES (2, NULL)
--# describe
INSERT INTO tt2 VALUES (21, 11)
--# describe
INSERT INTO tt2 VALUES (22, 11)
--# describe
select tt1.*, tt2.* from tt1 left join tt2 on tt1.joincol = tt2.joincol
--# describe
select tt1.*, tt2.* from tt2 right join tt1 on tt1.joincol = tt2.joincol
--# describe
insert into tbl_ra select i, i%100 from generate_series(1,1000)i
--# describe
select * from tbl_ra t1
where not exists (select 1 from tbl_ra t2 where t2.b = t1.a) and t1.b < 2
--# describe
insert into tt3 select x, repeat('xyzzy', 100) from generate_series(1,10000) x
--# describe
insert into tt4 values (0),(1),(9999)
--# describe
SELECT a.f1
FROM tt4 a
LEFT JOIN (
        SELECT b.f1
        FROM tt3 b LEFT JOIN tt3 c ON (b.f1 = c.f1)
        WHERE COALESCE(c.f1, 0) = 0
) AS d ON (a.f1 = d.f1)
WHERE COALESCE(d.f1, 0) = 0
ORDER BY 1
--# describe
insert into tt5 values(1, 10)
--# describe
insert into tt5 values(1, 11)
--# describe
insert into tt6 values(1, 9)
--# describe
insert into tt6 values(1, 2)
--# describe
insert into tt6 values(2, 9)
--# describe
select * from tt5,tt6 where tt5.f1 = tt6.f1 and tt5.f1 = tt5.f2 - tt6.f2
--# describe
insert into xx values (1)
--# describe
insert into xx values (2)
--# describe
insert into xx values (3)
--# describe
insert into yy values (101, 1)
--# describe
insert into yy values (201, 2)
--# describe
insert into yy values (301, NULL)
--# describe
select yy.pkyy as yy_pkyy, yy.pkxx as yy_pkxx, yya.pkyy as yya_pkyy,
       xxa.pkxx as xxa_pkxx, xxb.pkxx as xxb_pkxx
from yy
     left join (SELECT * FROM yy where pkyy = 101) as yya ON yy.pkyy = yya.pkyy
     left join xx xxa on yya.pkxx = xxa.pkxx
     left join xx xxb on coalesce (xxa.pkxx, 1) = xxb.pkxx
--# describe
insert into zt1 values(53)
--# describe
insert into zt2 values(53)
--# describe
select * from
  zt2 left join zt3 on (f2 = f3)
      left join zt1 on (f3 = f1)
where f2 = 53
--# describe
select * from
  zt1 left join zt2 on (zt1.f1 = f2)
      left join zt3 on (f2 = f3)
      left join zt1 zt1b on (f3 = zt1b.f1)
where zt1.f1 = 53
--# describe
select * from
  zt1 left join zt1 zt1b on (zt1.f1 = zt1b.f1 and zt1b.f1 = 53)
      left join (zt3 left join zt2 on (f3 = f2)) on (zt1b.f1 = f3)
--# describe
select * from a left join b on i = x and i = y and x = i
--# describe
select t1.q2, count(t2.*)
from int8_tbl t1 left join int8_tbl t2 on (t1.q2 = t2.q1)
group by t1.q2 order by 1
--# describe
select t1.q2, count(t2.*)
from int8_tbl t1 left join (select * from int8_tbl) t2 on (t1.q2 = t2.q1)
group by t1.q2 order by 1
--# describe
select t1.q2, count(t2.*)
from int8_tbl t1 left join (select * from int8_tbl offset 0) t2 on (t1.q2 = t2.q1)
group by t1.q2 order by 1
--# describe
select t1.q2, count(t2.*)
from int8_tbl t1 left join
  (select q1, case when q2=1 then 1 else q2 end as q2 from int8_tbl) t2
  on (t1.q2 = t2.q1)
group by t1.q2 order by 1
--# describe
select t1.q2, count(t23)
from int8_tbl t1 left join
  (int8_tbl t2 join int4_tbl t3 on t3.f1 = 0) t23
  on (t1.q2 = t23.q1)
group by t1.q2 order by 1
--# describe
select t23, count(*)
from int8_tbl t1 left join
  (int8_tbl t2 join int4_tbl t3 on t3.f1 = 0) t23
  on (t1.q2 = t23.q1)
group by t23 order by 1
--# describe
select t1.q1, t1.q2, (select t23::text)
from int8_tbl t1 left join
  ((select from int4_tbl where f1 = 0) t2
   cross join (select from int4_tbl where f1 = 0) t3) t23
  on (t1.q1 = 123)
order by 1, 2
--# describe
select t1.q1, t1.q2, f
from int8_tbl t1 left join
  ((select from int4_tbl where f1 = 0) t2
   left join (select from int4_tbl where f1 = 0) t3 on true) t23
  on (t1.q1 = 123),
  length(t23::text) f
order by 1, 2
--# describe
select 1 from (unnest(array[1, (select sum(f1) from int4_tbl)]) as u(b)
               right join (values (1)) as v(b) using (b)
               full join int8_tbl i8 on true) as j,
  length(j::text) f
--# describe
select (j is null) from int4_tbl i4
  left join (int8_tbl i8 join lateral (select i4.f1 from (values (3)) v) ss(x) on true) as j
  on false
--# describe
select j from int4_tbl i4
  left join (lateral (values (i4.f1)) as v(a) cross join int8_tbl i8) as j
  on (j.q1 = 123 and j.q2 = 456),
  int4_tbl i4b
where i4.f1 = 0
order by 1
--# describe
select i4.f1, (select j::text)
from int4_tbl i4
  left join (lateral (select i4.f1) ss(x) cross join (select 1) s2(y)) j
  on (i4.f1 = 0)
order by 1
--# describe
insert into a (code) values ('p')
--# describe
insert into a (code) values ('q')
--# describe
insert into b (a, num) values ('p', 1)
--# describe
insert into b (a, num) values ('p', 2)
--# describe
insert into c (name, a) values ('A', 'p')
--# describe
insert into c (name, a) values ('B', 'q')
--# describe
insert into c (name, a) values ('C', null)
--# describe
select c.name, ss.code, ss.b_cnt, ss.const
from c left join
  (select a.code, coalesce(b_grp.cnt, 0) as b_cnt, -1 as const
   from a left join
     (select count(1) as cnt, b.a from b group by b.a) as b_grp
     on a.code = b_grp.a
  ) as ss
  on (c.a = ss.code)
order by c.name
--# describe
SELECT * FROM
( SELECT 1 as key1 ) sub1
LEFT JOIN
( SELECT sub3.key3, sub4.value2, COALESCE(sub4.value2, 66) as value3 FROM
    ( SELECT 1 as key3 ) sub3
    LEFT JOIN
    ( SELECT sub5.key5, COALESCE(sub6.value1, 1) as value2 FROM
        ( SELECT 1 as key5 ) sub5
        LEFT JOIN
        ( SELECT 2 as key6, 42 as value1 ) sub6
        ON sub5.key5 = sub6.key6
    ) sub4
    ON sub4.key5 = sub3.key3
) sub2
ON sub1.key1 = sub2.key3
--# describe
SELECT * FROM
( SELECT 1 as key1 ) sub1
LEFT JOIN
( SELECT sub3.key3, value2, COALESCE(value2, 66) as value3 FROM
    ( SELECT 1 as key3 ) sub3
    LEFT JOIN
    ( SELECT sub5.key5, COALESCE(sub6.value1, 1) as value2 FROM
        ( SELECT 1 as key5 ) sub5
        LEFT JOIN
        ( SELECT 2 as key6, 42 as value1 ) sub6
        ON sub5.key5 = sub6.key6
    ) sub4
    ON sub4.key5 = sub3.key3
) sub2
ON sub1.key1 = sub2.key3
--# describe
insert into nt1 values (1,true,true)
--# describe
insert into nt1 values (2,true,false)
--# describe
insert into nt1 values (3,false,false)
--# describe
select * from
  int8_tbl t1 left join
  (select q1 as x, 42 as y from int8_tbl t2) ss
  on t1.q2 = ss.x
where
  1 = (select 1 from int8_tbl t3 where ss.y is not null limit 1)
order by 1,2
--# describe
select * from
  int4_tbl as i41,
  lateral
    (select 1 as x from
      (select i41.f1 as lat,
              i42.f1 as loc from
         int8_tbl as i81, int4_tbl as i42) as ss1
      right join int4_tbl as i43 on (i43.f1 > 1)
      where ss1.loc = ss1.lat) as ss2
where i41.f1 > 0
--# describe
select * from int4_tbl a full join int4_tbl b on true
--# describe
select * from int4_tbl a full join int4_tbl b on false
--# describe
select * from
  (select 1 as x) ss1 left join (select 2 as y) ss2 on (true),
  lateral (select ss2.y as z limit 1) ss3
--# describe
select * from (values (1),(2)) v(x)
  left join (select q from (select 7 as q from (select where false) ss1) ss2
             left join (select 8 as z) ss3 on true) ss4 on true
--# describe
select ss.z
from (select 1) s1 left join
  ((select 1) s2 left join (select 1 as x) v on true
   cross join (lateral (select coalesce(v.x, 0) as z, f1 from int4_tbl) ss
               cross join lateral (select ss.f1 offset 0) g))
  on true
--# describe
select s1.x
from (values (1)) as v(x),
     lateral (select v.x + 1, 2) as s1(x, y)
     cross join generate_series(s1.y, s1.y) as g
group by grouping sets (1, 1)
--# describe
select * from
  (select 0 as z) as t1
  left join
  (select true as a) as t2
  on true,
  lateral (select true as b
           union all
           select a as b) as t3
where b
--# describe
with ctetable as not materialized ( select 1 as f1 )
select * from ctetable c1
where f1 in ( select c3.f1 from ctetable c2 full join ctetable c3 on true )
--# describe
insert into t_append values (1, 1)
--# describe
insert into t_append values (2, 3)
--# describe
select t1.a, s.a from t_append t1
  left join t_append t2 on t1.a = t2.b
  join lateral (
    select t1.a as a union all select t2.a as a
  ) s on true
where s.a is not null
--# describe
select * from
(values (1, array[10,20]), (2, array[20,30])) as v1(v1x,v1ys)
left join (values (1, 10), (2, 20)) as v2(v2x,v2y) on v2x = v1x
left join unnest(v1ys) as u1(u1y) on u1y = v2y
--# describe
select * from int8_tbl t1 left join int8_tbl t2 on t1.q2 = t2.q1,
  lateral (select * from int8_tbl t3 where t2.q1 = t2.q2) ss
--# describe
select * from
int4_tbl i0 left join
( (select *, 123 as x from int4_tbl i1) ss1
  left join
  (select *, q2 as x from int8_tbl i2) ss2
  using (x)
) ss0
on (i0.f1 = ss0.f1)
order by i0.f1, x
--# describe
select t1.* from
  text_tbl t1
  left join (select *, '***'::text as d1 from int8_tbl i8b1) b1
    left join int8_tbl i8
      left join (select *, null::int as d2 from int8_tbl i8b2) b2
      on (i8.q1 = b2.q1)
    on (b2.d2 = b1.q2)
  on (t1.f1 = b1.d1)
  left join int4_tbl i4
  on (i8.q2 = i4.f1)
--# describe
select t1.* from
  text_tbl t1
  left join (select *, '***'::text as d1 from int8_tbl i8b1) b1
    left join int8_tbl i8
      left join (select *, null::int as d2 from int8_tbl i8b2, int4_tbl i4b2) b2
      on (i8.q1 = b2.q1)
    on (b2.d2 = b1.q2)
  on (t1.f1 = b1.d1)
  left join int4_tbl i4
  on (i8.q2 = i4.f1)
--# describe
select t1.* from
  text_tbl t1
  left join (select *, '***'::text as d1 from int8_tbl i8b1) b1
    left join int8_tbl i8
      left join (select *, null::int as d2 from int8_tbl i8b2, int4_tbl i4b2
                 where q1 = f1) b2
      on (i8.q1 = b2.q1)
    on (b2.d2 = b1.q2)
  on (t1.f1 = b1.d1)
  left join int4_tbl i4
  on (i8.q2 = i4.f1)
--# describe
select * from
  text_tbl t1
  inner join int8_tbl i8
  on i8.q2 = 456
  right join text_tbl t2
  on t1.f1 = 'doh!'
  left join int4_tbl i4
  on i8.q1 = i4.f1
--# describe
select * from
  text_tbl t1
  left join int8_tbl i8
  on i8.q2 = 123,
  lateral (select i8.q1, t2.f1 from text_tbl t2 limit 1) as ss
where t1.f1 = ss.f1
--# describe
select * from
  text_tbl t1
  left join int8_tbl i8
  on i8.q2 = 123,
  lateral (select i8.q1, t2.f1 from text_tbl t2 limit 1) as ss1,
  lateral (select ss1.* from text_tbl t3 limit 1) as ss2
where t1.f1 = ss2.f1
--# describe
select 1 from
  text_tbl as tt1
  inner join text_tbl as tt2 on (tt1.f1 = 'foo')
  left join text_tbl as tt3 on (tt3.f1 = 'foo')
  left join text_tbl as tt4 on (tt3.f1 = tt4.f1),
  lateral (select tt4.f1 as c0 from text_tbl as tt5 limit 1) as ss1
where tt1.f1 = ss1.c0
--# describe
select 1 from
  int4_tbl as i4
  inner join
    ((select 42 as n from int4_tbl x1 left join int8_tbl x2 on f1 = q1) as ss1
     right join (select 1 as z) as ss2 on true)
  on false,
  lateral (select i4.f1, ss1.n from int8_tbl as i8 limit 1) as ss3
--# describe
select ss2.* from
  int4_tbl i41
  left join int8_tbl i8
    join (select i42.f1 as c1, i43.f1 as c2, 42 as c3
          from int4_tbl i42, int4_tbl i43) ss1
    on i8.q1 = ss1.c2
  on i41.f1 = ss1.c1,
  lateral (select i41.*, i8.*, ss1.* from text_tbl limit 1) ss2
where ss1.c2 = 0
--# describe
select 1 from int4_tbl t1 left join int4_tbl t2 on true,
  lateral (select t2.f1 offset 0) s1 left join int8_tbl t3 on s1.f1 = t3.q1,
  lateral (select t3.q2 offset 0) s2
where s2.q2 > t1.f1
--# describe
select count(*) from int4_tbl t1 left join int4_tbl t2 on true,
  lateral (select t2.f1 offset 0) s1 full join int8_tbl t3 on s1.f1 = t3.q1,
  lateral (select t3.q2 offset 0) s2
where s2.q2 > t1.f1
--# describe
select count(*) from int4_tbl t1 left join int4_tbl t2 on true,
  lateral (select t2.f1 offset 0) s1 join int8_tbl t3 on s1.f1 = t3.q1,
  lateral (select t3.q2 offset 0) s2
where s2.q2 > t1.f1
--# describe
select a.q2, b.q1
  from int8_tbl a left join int8_tbl b on a.q2 = coalesce(b.q1, 1)
  where coalesce(b.q1, 1) > 0
--# describe
select * from
  (select * from int8_tbl i81 join (values(123,2)) v(v1,v2) on q2=v1) ss1
full join
  (select * from (values(456,2)) w(v1,v2) join int8_tbl i82 on q2=v1) ss2
on true
--# describe
INSERT INTO a VALUES (0, 0), (1, NULL)
--# describe
INSERT INTO b VALUES (0, 0), (1, NULL)
--# describe
INSERT INTO c VALUES (0), (1)
--# describe
INSERT INTO d VALUES (1,3), (2,2), (3,1)
--# describe
select d.* from d left join
  (select distinct on (id) id, generate_series(1, 2) as g from b order by id) s
  on d.a = s.id
  order by 1, 2
--# describe
insert into parent values (1, 10), (2, 20), (3, 30)
--# describe
insert into child values (1, 100), (4, 400)
--# describe
select p.* from parent p left join child c on (p.k = c.k)
--# describe
select p.*, linked from parent p
  left join (select c.*, true as linked from child c) as ss
  on (p.k = ss.k)
--# describe
select p.* from
  parent p left join child c on (p.k = c.k)
  where p.k = 1 and p.k = 2
--# describe
select p.* from
  (parent p left join child c on (p.k = c.k)) join parent x on p.k = x.k
  where p.k = 1 and p.k = 2
--# describe
INSERT INTO a VALUES (0), (1)
--# describe
INSERT INTO b VALUES (0, 0), (1, NULL)
--# describe
SELECT * FROM b LEFT JOIN a ON (b.a_id = a.id) WHERE (a.id IS NULL OR a.id > 0)
--# describe
SELECT b.* FROM b LEFT JOIN a ON (b.a_id = a.id) WHERE (a.id IS NULL OR a.id > 0)
--# describe
insert into innertab values(123, 42)
--# describe
SELECT * FROM
    (SELECT 1 AS x) ss1
  LEFT JOIN
    (SELECT q1, q2, COALESCE(dat1, q1) AS y
     FROM int8_tbl LEFT JOIN innertab ON q2 = id) ss2
  ON true
--# describe
insert into t values (1)
--# describe
select 1
from t t1
  left join (select 2 as c
             from t t2 left join t t3 on t2.a = t3.a) s
    on true
where t1.a = s.c
--# describe
insert into items values ('item1', 'alice')
--# describe
with viewer as (select 'bob' as id)
select count(*) from items
  left join follows on follows.item_id = items.id and follows.user_id = 'bob'
  left join viewer on true
where items.owner = viewer.id
--# describe
insert into t values (1,1), (2,2)
--# describe
select t1.a, s.*
from t t1
  left join lateral (select t2.a, coalesce(t1.a, 1) as c
                     from t t2 left join t t3 on t2.a = t3.a) s
  on true
  left join t t4 on true
where s.a < s.c
--# describe
insert into parttbl values (11), (12)
--# describe
select * from
  (select *, 12 as phv from parttbl) as ss
  right join int4_tbl on true
where ss.a = ss.phv and f1 = 0
--# describe
select * from
  int8_tbl x join (int4_tbl x cross join int4_tbl y) j on q1 = f1
--# describe
select * from
  int8_tbl x join (int4_tbl x cross join int4_tbl y) j on q1 = y.f1
--# describe
select * from
  int8_tbl x join (int4_tbl x cross join int4_tbl y(ff)) j on q1 = f1
--# describe
select atts.relid::regclass, s.* from pg_stats s join
    pg_attribute a on s.attname = a.attname and s.tablename =
    a.attrelid::regclass::text join (select unnest(indkey) attnum,
    indexrelid from pg_index i) atts on atts.attnum = a.attnum where
    schemaname != 'pg_catalog'
--# describe
select *, (select r from (select q1 as q2) x, (select q2 as r) y) from int8_tbl
--# describe
select *, (select r from (select q1 as q2) x, lateral (select q2 as r) y) from int8_tbl
--# describe
select * from generate_series(100,200) g,
  lateral (select * from int8_tbl a where g = q1 union all
           select * from int8_tbl b where g = q2) ss
--# describe
select * from int8_tbl a,
  int8_tbl x left join lateral (select a.q1 from int4_tbl y) ss(z)
    on x.q2 = ss.z
  order by a.q1, a.q2, x.q1, x.q2, ss.z
--# describe
select * from (select f1/2 as x from int4_tbl) ss1 join int4_tbl i4 on x = f1,
  lateral (select x) ss2(y)
--# describe
select * from (select f1 as x from int4_tbl) ss1 join int4_tbl i4 on x = f1,
  lateral (values(x)) ss2(y)
--# describe
select * from ((select f1/2 as x from int4_tbl) ss1 join int4_tbl i4 on x = f1) j,
  lateral (select x) ss2(y)
--# describe
select * from (values(1)) x(lb),
  lateral generate_series(lb,4) x4
--# describe
select * from (select f1/1000000000 from int4_tbl) x(lb),
  lateral generate_series(lb,4) x4
--# describe
select * from (values(1)) x(lb),
  lateral (values(lb)) y(lbcopy)
--# describe
select * from (values(1)) x(lb),
  lateral (select lb from int4_tbl) y(lbcopy)
--# describe
select * from
  int8_tbl x left join (select q1,coalesce(q2,0) q2 from int8_tbl) y on x.q2 = y.q1,
  lateral (values(x.q1,y.q1,y.q2)) v(xq1,yq1,yq2)
--# describe
select * from
  int8_tbl x left join (select q1,coalesce(q2,0) q2 from int8_tbl) y on x.q2 = y.q1,
  lateral (select x.q1,y.q1,y.q2) v(xq1,yq1,yq2)
--# describe
select x.* from
  int8_tbl x left join (select q1,coalesce(q2,0) q2 from int8_tbl) y on x.q2 = y.q1,
  lateral (select x.q1,y.q1,y.q2) v(xq1,yq1,yq2)
--# describe
select v.* from
  (int8_tbl x left join (select q1,coalesce(q2,0) q2 from int8_tbl) y on x.q2 = y.q1)
  left join int4_tbl z on z.f1 = x.q2,
  lateral (select x.q1,y.q1 union all select x.q2,y.q2) v(vx,vy)
--# describe
select v.* from
  (int8_tbl x left join (select q1,(select coalesce(q2,0)) q2 from int8_tbl) y on x.q2 = y.q1)
  left join int4_tbl z on z.f1 = x.q2,
  lateral (select x.q1,y.q1 union all select x.q2,y.q2) v(vx,vy)
--# describe
select v.* from
  (int8_tbl x left join (select q1,(select coalesce(q2,0)) q2 from int8_tbl) y on x.q2 = y.q1)
  left join int4_tbl z on z.f1 = x.q2,
  lateral (select x.q1,y.q1 from onerow union all select x.q2,y.q2 from onerow) v(vx,vy)
--# describe
select * from
  int8_tbl a left join
  lateral (select *, a.q2 as x from int8_tbl b) ss on a.q2 = ss.q1
--# describe
select * from
  int8_tbl a left join
  lateral (select *, coalesce(a.q2, 42) as x from int8_tbl b) ss on a.q2 = ss.q1
--# describe
select * from
  int8_tbl x left join int8_tbl y on x.q2 = y.q1,
  lateral (select x.q1 as v union all select x.q1 + y.q2) ss
where x.q2 = ss.v
--# describe
select * from
  int8_tbl x left join int8_tbl y on true
  left join (int8_tbl z join
             lateral (select z.q1 as v union all select y.q1 + z.q1) ss
             on z.q2 = ss.v)
    on y.q1 = 1
--# describe
select * from int4_tbl t1 join
  (int4_tbl t2 cross join lateral
     (select q1 from int8_tbl where q2 < t1.f1
      union all
      select q1 from int8_tbl where q2 < t1.f1) s)
  on t1.f1 = s.q1 + t1.f1
--# describe
select * from int4_tbl i left join
  lateral (select * from int2_tbl j where i.f1 = j.f1) k on true
--# describe
select * from int4_tbl i left join
  lateral (select coalesce(i) from int2_tbl j where i.f1 = j.f1) k on true
--# describe
select * from int4_tbl a,
  lateral (
    select * from int4_tbl b left join int8_tbl c on (b.f1 = q1 and a.f1 = q2)
  ) ss
--# describe
select * from
  int8_tbl a left join lateral
  (select b.q1 as bq1, c.q1 as cq1, least(a.q1,b.q1,c.q1) from
   int8_tbl b cross join int8_tbl c) ss
  on a.q2 = ss.bq1
--# describe
select * from
  (select 0 as val0) as ss0
  left join (select 1 as val) as ss1 on true
  left join lateral (select ss1.val as val_filtered where false) as ss2 on true
--# describe
select * from
  ((select 2 as v) union all (select 3 as v)) as q1
  cross join lateral
  ((select * from
      ((select 4 as v) union all (select 5 as v)) as q3)
   union all
   (select q1.v)
  ) as q2
--# describe
SELECT * FROM (int8_tbl i cross join int4_tbl j) ss(a,b,c,d)
--# describe
select * from (values (0), (1)) v(id),
lateral (select * from int8_tbl t1,
         lateral (select * from
                    (select * from int8_tbl t2
                     where (q1, random() > 0) = any (select q2, random() > 0 from int8_tbl t3
                                     where q2 = (select greatest(t1.q1,t2.q2))
                                       and (select v.id=0)) offset 0) ss2) ss
         where t1.q1 = ss.q2) ss0
--# describe
select i4.f1, ss.x, i8.q1
from int4_tbl i4,
  lateral (select (j is null)::int
           from ((select i4.f1) s left join (select 1) v on false) j) ss(x)
  left join int8_tbl i8 on ss.x = i8.q1
order by 1
--# describe
select i4.f1, i8.q1, ss.y
from int4_tbl i4,
  int8_tbl i8 left join
  lateral (select 1 from ((select i4.f1) s left join (select 1) v on false) j
           where length(j::text) > 3) ss(y) on true
where i4.f1 = 0
order by 1, 2
--# describe
select * from int4_tbl t1
  left join lateral
    (select t1.f1 from int4_tbl t3 where t3.f1 = 0) s(x) on true
  join int4_tbl t2 on -s.x = t2.f1
where t1.f1 = 123456
--# describe
select f1,g from int4_tbl a, (select f1 as g) ss
--# describe
select f1,g from int4_tbl a, (select a.f1 as g) ss
--# describe
select f1,g from int4_tbl a cross join (select f1 as g) ss
--# describe
select f1,g from int4_tbl a cross join (select a.f1 as g) ss
--# describe
select f1,g from int4_tbl a right join lateral generate_series(0, a.f1) g on true
--# describe
select f1,g from int4_tbl a full join lateral generate_series(0, a.f1) g on true
--# describe
select * from
  int8_tbl x cross join (int4_tbl x cross join lateral (select x.f1) ss)
--# describe
insert into join_ut1 values (101, 101, 'y'), (2, 2, 'z')
--# describe
insert into fkest select x, x/10, x/10, x/100 from generate_series(1,1000) x
--# describe
insert into fkest select x/10, x%10, x from generate_series(1,1000) x
--# describe
insert into fkest1 select x/10, x%10 from generate_series(1,1000) x
--# describe
insert into j1 values(1),(2),(3)
--# describe
insert into j2 values(1),(2),(3)
--# describe
insert into j3 values(1),(1)
--# describe
insert into j1 values(1,1),(1,2)
--# describe
insert into j2 values(1,1)
--# describe
insert into j3 values(1,1)
--# describe
insert into j2 values(1,2)
--# describe
select * from j1
inner join j2 on j1.id1 = j2.id1 and j1.id2 = j2.id2
where j1.id1 % 1000 = 1 and j2.id1 % 1000 = 1
--# describe
select * from j1
inner join j2 on j1.id1 = j2.id1 and j1.id2 = j2.id2
where j1.id1 % 1000 = 1 and j2.id1 % 1000 = 1 and j2.id1 = any (array[1])
--# describe
select * from j1
inner join j2 on j1.id1 = j2.id1 and j1.id2 = j2.id2
where j1.id1 % 1000 = 1 and j2.id1 % 1000 = 1 and j2.id1 >= any (array[1,5])
--# describe
INSERT INTO group_tbl SELECT 1, 1

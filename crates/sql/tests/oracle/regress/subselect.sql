-- Ported from PostgreSQL 17 src/test/regress/sql/subselect.sql (PostgreSQL
-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then
-- each query statement, described; 36 left out that use a psql
-- variable (0) or fail in Postgres only for an object of the suite
-- not ported.
CREATE TABLE CHAR_TBL(f1 char(4));
CREATE TABLE FLOAT8_TBL(f1 float8);
CREATE TABLE INT2_TBL(f1 int2);
CREATE TABLE INT4_TBL(f1 int4);
CREATE TABLE INT8_TBL(q1 int8, q2 int8);
CREATE TABLE TEXT_TBL (f1 text);
CREATE TABLE VARCHAR_TBL(f1 varchar(4));
CREATE TABLE SUBSELECT_TBL (
  f1 integer,
  f2 integer,
  f3 float
);
CREATE TEMP TABLE foo (id integer);
CREATE TEMP TABLE bar (id1 integer, id2 integer);
CREATE TABLE orderstest (
    approver_ref integer,
    po_ref integer,
    ordercanceled boolean
);
create temp table parts (
    partnum     text,
    cost        float8
);
create temp table shipped (
    ttype       char(2),
    ordnum      int4,
    partnum     text,
    value       float8
);
create temp table numeric_table (num_col numeric);
create temp table float_table (float_col float8);
create temp table ta (id int primary key, val int);
create temp table tb (id int primary key, aval int);
create temp table tc (id int primary key, aid int);
create temp table t1 (f1 numeric(14,0), f2 varchar(30));
create temp table table_a(id integer);
create temp table upsert(key int4 primary key, val text);
create temp table outer_7597 (f1 int4, f2 int4);
create temp table inner_7597(c1 int8, c2 int8);
create temp table outer_text (f1 text, f2 text);
create temp table inner_text (c1 text, c2 text);
create temp table notinouter (a int);
create temp table notininner (b int not null);
create temp table nocolumns();
create table sq_limit (pk int primary key, c1 int, c2 int);
create temp table json_tab (a int);
--# describe
SELECT 1 AS one WHERE 1 IN (SELECT 1)
--# describe
SELECT 1 AS zero WHERE 1 NOT IN (SELECT 1)
--# describe
SELECT 1 AS zero WHERE 1 IN (SELECT 2)
--# describe
SELECT * FROM (SELECT 1 AS x) ss
--# describe
SELECT * FROM ((SELECT 1 AS x)) ss
--# describe
SELECT * FROM ((SELECT 1 AS x)), ((SELECT * FROM ((SELECT 2 AS y))))
--# describe
(SELECT 2) UNION SELECT 2
--# describe
((SELECT 2)) UNION SELECT 2
--# describe
SELECT ((SELECT 2) UNION SELECT 2)
--# describe
SELECT (((SELECT 2)) UNION SELECT 2)
--# describe
SELECT (SELECT ARRAY[1,2,3])[1]
--# describe
SELECT ((SELECT ARRAY[1,2,3]))[2]
--# describe
SELECT (((SELECT ARRAY[1,2,3])))[3]
--# describe
INSERT INTO SUBSELECT_TBL VALUES (1, 2, 3)
--# describe
INSERT INTO SUBSELECT_TBL VALUES (2, 3, 4)
--# describe
INSERT INTO SUBSELECT_TBL VALUES (3, 4, 5)
--# describe
INSERT INTO SUBSELECT_TBL VALUES (1, 1, 1)
--# describe
INSERT INTO SUBSELECT_TBL VALUES (2, 2, 2)
--# describe
INSERT INTO SUBSELECT_TBL VALUES (3, 3, 3)
--# describe
INSERT INTO SUBSELECT_TBL VALUES (6, 7, 8)
--# describe
INSERT INTO SUBSELECT_TBL VALUES (8, 9, NULL)
--# describe
SELECT * FROM SUBSELECT_TBL
--# describe
SELECT f1 AS "Constant Select" FROM SUBSELECT_TBL
  WHERE f1 IN (SELECT 1)
--# describe
SELECT f1 AS "Uncorrelated Field" FROM SUBSELECT_TBL
  WHERE f1 IN (SELECT f2 FROM SUBSELECT_TBL)
--# describe
SELECT f1 AS "Uncorrelated Field" FROM SUBSELECT_TBL
  WHERE f1 IN (SELECT f2 FROM SUBSELECT_TBL WHERE
    f2 IN (SELECT f1 FROM SUBSELECT_TBL))
--# describe
SELECT f1, f2
  FROM SUBSELECT_TBL
  WHERE (f1, f2) NOT IN (SELECT f2, CAST(f3 AS int4) FROM SUBSELECT_TBL
                         WHERE f3 IS NOT NULL)
--# describe
SELECT f1 AS "Correlated Field", f2 AS "Second Field"
  FROM SUBSELECT_TBL upper
  WHERE f1 IN (SELECT f2 FROM SUBSELECT_TBL WHERE f1 = upper.f1)
--# describe
SELECT f1 AS "Correlated Field", f3 AS "Second Field"
  FROM SUBSELECT_TBL upper
  WHERE f1 IN
    (SELECT f2 FROM SUBSELECT_TBL WHERE CAST(upper.f2 AS float) = f3)
--# describe
SELECT f1 AS "Correlated Field", f3 AS "Second Field"
  FROM SUBSELECT_TBL upper
  WHERE f3 IN (SELECT upper.f1 + f2 FROM SUBSELECT_TBL
               WHERE f2 = CAST(f3 AS integer))
--# describe
SELECT f1 AS "Correlated Field"
  FROM SUBSELECT_TBL
  WHERE (f1, f2) IN (SELECT f2, CAST(f3 AS int4) FROM SUBSELECT_TBL
                     WHERE f3 IS NOT NULL)
--# describe
SELECT ROW(1, 2) = (SELECT f1, f2) AS eq FROM SUBSELECT_TBL
--# describe
SELECT ROW(1, 2) = (SELECT 3, 4) AS eq FROM SUBSELECT_TBL
--# describe
SELECT ROW(1, 2) = (SELECT f1, f2 FROM SUBSELECT_TBL)
--# describe
SELECT * FROM (SELECT * FROM int4_tbl), (VALUES (123456)) WHERE f1 = column1
--# describe
SELECT ss.f1 AS "Correlated Field", ss.f3 AS "Second Field"
  FROM SUBSELECT_TBL ss
  WHERE f1 NOT IN (SELECT f1+1 FROM INT4_TBL
                   WHERE f1 != ss.f1 AND f1 < 2147483647)
--# describe
select q1, float8(count(*)) / (select count(*) from int8_tbl)
from int8_tbl group by q1 order by q1
--# describe
SELECT *, pg_typeof(f1) FROM
  (SELECT 'foo' AS f1 FROM generate_series(1,3)) ss ORDER BY 1
--# describe
select 1 = all (select (select 1))
--# describe
INSERT INTO foo VALUES (1)
--# describe
INSERT INTO bar VALUES (1, 1)
--# describe
INSERT INTO bar VALUES (2, 2)
--# describe
INSERT INTO bar VALUES (3, 1)
--# describe
SELECT * FROM foo WHERE id IN
    (SELECT id2 FROM (SELECT DISTINCT id1, id2 FROM bar) AS s)
--# describe
SELECT * FROM foo WHERE id IN
    (SELECT id2 FROM (SELECT id1,id2 FROM bar GROUP BY id1,id2) AS s)
--# describe
SELECT * FROM foo WHERE id IN
    (SELECT id2 FROM (SELECT id1, id2 FROM bar UNION
                      SELECT id1, id2 FROM bar) AS s)
--# describe
SELECT * FROM foo WHERE id IN
    (SELECT id2 FROM (SELECT DISTINCT ON (id2) id1, id2 FROM bar) AS s)
--# describe
SELECT * FROM foo WHERE id IN
    (SELECT id2 FROM (SELECT id2 FROM bar GROUP BY id2) AS s)
--# describe
SELECT * FROM foo WHERE id IN
    (SELECT id2 FROM (SELECT id2 FROM bar UNION
                      SELECT id2 FROM bar) AS s)
--# describe
INSERT INTO orderstest VALUES (1, 1, false)
--# describe
INSERT INTO orderstest VALUES (66, 5, false)
--# describe
INSERT INTO orderstest VALUES (66, 6, false)
--# describe
INSERT INTO orderstest VALUES (66, 7, false)
--# describe
INSERT INTO orderstest VALUES (66, 1, true)
--# describe
INSERT INTO orderstest VALUES (66, 8, false)
--# describe
INSERT INTO orderstest VALUES (66, 1, false)
--# describe
INSERT INTO orderstest VALUES (77, 1, false)
--# describe
INSERT INTO orderstest VALUES (1, 1, false)
--# describe
INSERT INTO orderstest VALUES (66, 1, false)
--# describe
INSERT INTO orderstest VALUES (1, 1, false)
--# describe
insert into parts (partnum, cost) values (1, 1234.56)
--# describe
select f1, ss1 as relabel from
    (select *, (select sum(f1) from int4_tbl b where f1 >= a.f1) as ss1
     from int4_tbl a) ss
--# describe
insert into numeric_table values (1), (1.000000000000000000001), (2), (3)
--# describe
insert into float_table values (1), (2), (3)
--# describe
select * from float_table
  where float_col in (select num_col from numeric_table)
--# describe
select * from numeric_table
  where num_col in (select float_col from float_table)
--# describe
insert into ta values(1,1)
--# describe
insert into ta values(2,2)
--# describe
insert into tb values(1,1)
--# describe
insert into tb values(2,1)
--# describe
insert into tb values(3,2)
--# describe
insert into tb values(4,2)
--# describe
insert into tc values(1,1)
--# describe
insert into tc values(2,2)
--# describe
select
  ( select min(tb.id) from tb
    where tb.aval = (select ta.val from ta where ta.id = tc.aid) ) as min_tb_id
from tc
--# describe
select * from
  (select distinct f1, f2, (select f2 from t1 x where x.f1 = up.f1) as fs
   from t1 up) ss
group by f1,f2,fs
--# describe
insert into table_a values (42)
--# describe
select (1 = any(array_agg(f1))) = any (select false) from int4_tbl
--# describe
select q from (select max(f1) from int4_tbl group by f1 order by f1) q
--# describe
with q as (select max(f1) from int4_tbl group by f1 order by f1)
  select q from q
--# describe
select
  (select sq1) as qq1
from
  (select exists(select 1 from int4_tbl where f1 = q2) as sq1, 42 as dummy
   from int8_tbl) sq0
  join
  int4_tbl i4 on dummy = i4.f1
--# describe
select 1 from ((select (select 1) as x) ss1 cross join int4_tbl i4) j
  where (select 1 where j is null) is null
--# describe
select 1 from ((select (select 1) as x) ss1 cross join int4_tbl i4) j
  where (1, 1) in (select (j is null)::int, count(*) from int4_tbl)
--# describe
select 1 from ((select (select 1) as x) ss1 cross join int4_tbl i4) j
  where exists (select 1 from int4_tbl
                tablesample system ((j is null)::int * 100))
--# describe
insert into upsert values(1, 'val') on conflict (key) do update set val = 'not seen'
--# describe
insert into upsert values(1, 'val') on conflict (key) do update set val = 'seen with subselect ' || (select f1 from int4_tbl where f1 != 0 limit 1)::text
--# describe
select * from upsert
--# describe
with aa as (select 'int4_tbl' u from int4_tbl limit 1)
insert into upsert values (1, 'x'), (999, 'y')
on conflict (key) do update set val = (select u from aa)
returning *
--# describe
insert into outer_7597 values (0, 0)
--# describe
insert into outer_7597 values (1, 0)
--# describe
insert into outer_7597 values (0, null)
--# describe
insert into outer_7597 values (1, null)
--# describe
insert into inner_7597 values(0, null)
--# describe
select * from outer_7597 where (f1, f2) not in (select * from inner_7597)
--# describe
insert into outer_text values ('a', 'a')
--# describe
insert into outer_text values ('b', 'a')
--# describe
insert into outer_text values ('a', null)
--# describe
insert into outer_text values ('b', null)
--# describe
insert into inner_text values ('a', null)
--# describe
insert into inner_text values ('123', '456')
--# describe
select * from outer_text where (f1, f2) not in (select * from inner_text)
--# describe
select 'foo'::text in (select 'bar'::name union all select 'bar'::name)
--# describe
select row(row(row(1))) = any (select row(row(1)))
--# describe
select '1'::text in (select '1'::name union all select '1'::name)
--# describe
select * from int8_tbl where q1 in (select c1 from inner_text)
--# describe
select * from int8_tbl where q1 in (select c1 from inner_text)
--# describe
select * from int8_tbl where q1 in (select c1 from inner_text)
--# describe
select * from int8_tbl where q1 in (select c1 from inner_text)
--# describe
insert into notinouter values (null), (1)
--# describe
select * from notinouter where a not in (select b from notininner)
--# describe
select exists(select * from nocolumns)
--# describe
select val.x
  from generate_series(1,10) as s(i),
  lateral (
    values ((select s.i + 1)), (s.i + 101)
  ) as val(x)
where s.i < 10 and (select val.x) < 110
--# describe
select * from
(values
  (3 not in (select * from (values (1), (2)) ss1)),
  (false)
) ss
--# describe
select * from int4_tbl o where (f1, f1) in
  (select f1, generate_series(1,50) / 10 g from int4_tbl i group by f1)
--# describe
select (select q from
         (select 1,2,3 where f1 > 0
          union all
          select 4,5,6.0 where f1 <= 0
         ) q )
from int4_tbl
--# describe
select * from
    int4_tbl i4,
    lateral (
        select i4.f1 > 1 as b, 1 as id
        from (select random() order by 1) as t1
      union all
        select true as b, 2 as id
    ) as t2
where b and f1 >= 0
--# describe
insert into sq_limit values
    (1, 1, 1),
    (2, 2, 2),
    (3, 3, 3),
    (4, 4, 4),
    (5, 1, 1),
    (6, 2, 2),
    (7, 3, 3),
    (8, 4, 4)
--# describe
select * from (select pk,c2 from sq_limit order by c1,pk) as x limit 3
--# describe
insert into json_tab values (1)
--# describe
select * from json_tab t1 left join (select json_array(1, a) from json_tab t2) s on false
--# describe
select tname, attname from (
select relname::information_schema.sql_identifier as tname, * from
  (select * from pg_class c) ss1) ss2
  right join pg_attribute a on a.attrelid = ss2.oid
where tname = 'tenk1' and attnum = 1
--# describe
select t1.q1, x from
  int8_tbl t1 left join
  (int8_tbl t2 left join
   lateral (select t2.q1+t3.q1 as x, * from int8_tbl t3) t3 on t2.q2 = t3.q2)
  on t1.q2 = t2.q2
order by 1, 2
--# describe
with recursive x(a) as
  ((values ('a'), ('b'))
   union all
   (with z as not materialized (select * from x)
    select z.a || z1.a as a from z cross join z as z1
    where length(z.a || z1.a) < 5))
select * from x
--# describe
with recursive x(a) as
  ((values ('a'), ('b'))
   union all
   (with z as not materialized (select * from x)
    select z.a || z.a as a from z
    where length(z.a || z.a) < 5))
select * from x

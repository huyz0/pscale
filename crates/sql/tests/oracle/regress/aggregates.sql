-- Ported from PostgreSQL 17 src/test/regress/sql/aggregates.sql (PostgreSQL
-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then
-- each query statement, described; 97 left out that use a psql
-- variable (0) or fail in Postgres only for an object of the suite
-- not ported.
CREATE TABLE CHAR_TBL(f1 char(4));
CREATE TABLE FLOAT8_TBL(f1 float8);
CREATE TABLE INT2_TBL(f1 int2);
CREATE TABLE INT4_TBL(f1 int4);
CREATE TABLE INT8_TBL(q1 int8, q2 int8);
CREATE TABLE TEXT_TBL (f1 text);
CREATE TABLE VARCHAR_TBL(f1 varchar(4));
CREATE TABLE aggtest (
	a 			int2,
	b			float4
);
CREATE TABLE regr_test (x float8, y float8);
CREATE TEMPORARY TABLE bool_test(
  b1 BOOL,
  b2 BOOL,
  b3 BOOL,
  b4 BOOL);
create table minmaxtest(f1 int);
create temp table t1 (a int, b int, c int, d int, primary key (a, b));
create temp table t2 (x int, y int, z int, primary key (x, y));
create temp table t3 (a int, b int, c int, primary key(a, b) deferrable);
create temp table p_t1 (
  a int,
  b int,
  c int,
  d int,
  primary key(a,b)
) partition by list(a);
create table bytea_test_table(v bytea);
CREATE TABLE agg_sort_order (c1 int PRIMARY KEY, c2 int);
--# describe
SELECT avg(a) AS avg_32 FROM aggtest WHERE a < 100
--# describe
SELECT any_value(v) FROM (VALUES (1), (2), (3)) AS v (v)
--# describe
SELECT any_value(v) FROM (VALUES (NULL)) AS v (v)
--# describe
SELECT any_value(v) FROM (VALUES (NULL), (1), (2)) AS v (v)
--# describe
SELECT any_value(v) FROM (VALUES (array['hello', 'world'])) AS v (v)
--# describe
SELECT avg(b)::numeric(10,3) AS avg_107_943 FROM aggtest
--# describe
SELECT sum(a) AS sum_198 FROM aggtest
--# describe
SELECT sum(b) AS avg_431_773 FROM aggtest
--# describe
SELECT max(a) AS max_100 FROM aggtest
--# describe
SELECT max(aggtest.b) AS max_324_78 FROM aggtest
--# describe
SELECT stddev_pop(b) FROM aggtest
--# describe
SELECT stddev_samp(b) FROM aggtest
--# describe
SELECT var_pop(b) FROM aggtest
--# describe
SELECT var_samp(b) FROM aggtest
--# describe
SELECT stddev_pop(b::numeric) FROM aggtest
--# describe
SELECT stddev_samp(b::numeric) FROM aggtest
--# describe
SELECT var_pop(b::numeric) FROM aggtest
--# describe
SELECT var_samp(b::numeric) FROM aggtest
--# describe
SELECT var_pop(1.0::float8), var_samp(2.0::float8)
--# describe
SELECT stddev_pop(3.0::float8), stddev_samp(4.0::float8)
--# describe
SELECT var_pop('inf'::float8), var_samp('inf'::float8)
--# describe
SELECT stddev_pop('inf'::float8), stddev_samp('inf'::float8)
--# describe
SELECT var_pop('nan'::float8), var_samp('nan'::float8)
--# describe
SELECT stddev_pop('nan'::float8), stddev_samp('nan'::float8)
--# describe
SELECT var_pop(1.0::float4), var_samp(2.0::float4)
--# describe
SELECT stddev_pop(3.0::float4), stddev_samp(4.0::float4)
--# describe
SELECT var_pop('inf'::float4), var_samp('inf'::float4)
--# describe
SELECT stddev_pop('inf'::float4), stddev_samp('inf'::float4)
--# describe
SELECT var_pop('nan'::float4), var_samp('nan'::float4)
--# describe
SELECT stddev_pop('nan'::float4), stddev_samp('nan'::float4)
--# describe
SELECT var_pop(1.0::numeric), var_samp(2.0::numeric)
--# describe
SELECT stddev_pop(3.0::numeric), stddev_samp(4.0::numeric)
--# describe
SELECT var_pop('inf'::numeric), var_samp('inf'::numeric)
--# describe
SELECT stddev_pop('inf'::numeric), stddev_samp('inf'::numeric)
--# describe
SELECT var_pop('nan'::numeric), var_samp('nan'::numeric)
--# describe
SELECT stddev_pop('nan'::numeric), stddev_samp('nan'::numeric)
--# describe
select sum(null::int4) from generate_series(1,3)
--# describe
select sum(null::int8) from generate_series(1,3)
--# describe
select sum(null::numeric) from generate_series(1,3)
--# describe
select sum(null::float8) from generate_series(1,3)
--# describe
select avg(null::int4) from generate_series(1,3)
--# describe
select avg(null::int8) from generate_series(1,3)
--# describe
select avg(null::numeric) from generate_series(1,3)
--# describe
select avg(null::float8) from generate_series(1,3)
--# describe
select sum('NaN'::numeric) from generate_series(1,3)
--# describe
select avg('NaN'::numeric) from generate_series(1,3)
--# describe
SELECT sum(x::float8), avg(x::float8), var_pop(x::float8)
FROM (VALUES ('1'), ('infinity')) v(x)
--# describe
SELECT sum(x::float8), avg(x::float8), var_pop(x::float8)
FROM (VALUES ('infinity'), ('1')) v(x)
--# describe
SELECT sum(x::float8), avg(x::float8), var_pop(x::float8)
FROM (VALUES ('infinity'), ('infinity')) v(x)
--# describe
SELECT sum(x::float8), avg(x::float8), var_pop(x::float8)
FROM (VALUES ('-infinity'), ('infinity')) v(x)
--# describe
SELECT sum(x::float8), avg(x::float8), var_pop(x::float8)
FROM (VALUES ('-infinity'), ('-infinity')) v(x)
--# describe
SELECT sum(x::numeric), avg(x::numeric), var_pop(x::numeric)
FROM (VALUES ('1'), ('infinity')) v(x)
--# describe
SELECT sum(x::numeric), avg(x::numeric), var_pop(x::numeric)
FROM (VALUES ('infinity'), ('1')) v(x)
--# describe
SELECT sum(x::numeric), avg(x::numeric), var_pop(x::numeric)
FROM (VALUES ('infinity'), ('infinity')) v(x)
--# describe
SELECT sum(x::numeric), avg(x::numeric), var_pop(x::numeric)
FROM (VALUES ('-infinity'), ('infinity')) v(x)
--# describe
SELECT sum(x::numeric), avg(x::numeric), var_pop(x::numeric)
FROM (VALUES ('-infinity'), ('-infinity')) v(x)
--# describe
SELECT avg(x::float8), var_pop(x::float8)
FROM (VALUES (100000003), (100000004), (100000006), (100000007)) v(x)
--# describe
SELECT avg(x::float8), var_pop(x::float8)
FROM (VALUES (7000000000005), (7000000000007)) v(x)
--# describe
SELECT regr_count(b, a) FROM aggtest
--# describe
SELECT regr_sxx(b, a) FROM aggtest
--# describe
SELECT regr_syy(b, a) FROM aggtest
--# describe
SELECT regr_sxy(b, a) FROM aggtest
--# describe
SELECT regr_avgx(b, a), regr_avgy(b, a) FROM aggtest
--# describe
SELECT regr_r2(b, a) FROM aggtest
--# describe
SELECT regr_slope(b, a), regr_intercept(b, a) FROM aggtest
--# describe
SELECT covar_pop(b, a), covar_samp(b, a) FROM aggtest
--# describe
SELECT corr(b, a) FROM aggtest
--# describe
SELECT covar_pop(1::float8,2::float8), covar_samp(3::float8,4::float8)
--# describe
SELECT covar_pop(1::float8,'inf'::float8), covar_samp(3::float8,'inf'::float8)
--# describe
SELECT covar_pop(1::float8,'nan'::float8), covar_samp(3::float8,'nan'::float8)
--# describe
INSERT INTO regr_test VALUES (10,150),(20,250),(30,350),(80,540),(100,200)
--# describe
SELECT count(*), sum(x), regr_sxx(y,x), sum(y),regr_syy(y,x), regr_sxy(y,x)
FROM regr_test WHERE x IN (10,20,30,80)
--# describe
SELECT count(*), sum(x), regr_sxx(y,x), sum(y),regr_syy(y,x), regr_sxy(y,x)
FROM regr_test
--# describe
SELECT float8_accum('{4,140,2900}'::float8[], 100)
--# describe
SELECT float8_regr_accum('{4,140,2900,1290,83075,15050}'::float8[], 200, 100)
--# describe
SELECT count(*), sum(x), regr_sxx(y,x), sum(y),regr_syy(y,x), regr_sxy(y,x)
FROM regr_test WHERE x IN (10,20,30)
--# describe
SELECT count(*), sum(x), regr_sxx(y,x), sum(y),regr_syy(y,x), regr_sxy(y,x)
FROM regr_test WHERE x IN (80,100)
--# describe
SELECT float8_combine('{3,60,200}'::float8[], '{0,0,0}'::float8[])
--# describe
SELECT float8_combine('{0,0,0}'::float8[], '{2,180,200}'::float8[])
--# describe
SELECT float8_combine('{3,60,200}'::float8[], '{2,180,200}'::float8[])
--# describe
SELECT float8_regr_combine('{3,60,200,750,20000,2000}'::float8[],
                           '{0,0,0,0,0,0}'::float8[])
--# describe
SELECT float8_regr_combine('{0,0,0,0,0,0}'::float8[],
                           '{2,180,200,740,57800,-3400}'::float8[])
--# describe
SELECT float8_regr_combine('{3,60,200,750,20000,2000}'::float8[],
                           '{2,180,200,740,57800,-3400}'::float8[])
--# describe
SELECT sum2(q1,q2) FROM int8_tbl
--# describe
select s1, s2, sm
from generate_series(1, 3) s1,
     lateral (select s2, sum(s1 + s2) sm
              from generate_series(1, 3) s2 group by s2) ss
order by 1, 2
--# describe
select array(select sum(x+y) s
            from generate_series(1,3) y group by y order by s)
  from generate_series(1,3) x
--# describe
SELECT
  
  
  booland_statefunc(NULL, NULL)  IS NULL AS "t",
  booland_statefunc(TRUE, NULL)  IS NULL AS "t",
  booland_statefunc(FALSE, NULL) IS NULL AS "t",
  booland_statefunc(NULL, TRUE)  IS NULL AS "t",
  booland_statefunc(NULL, FALSE) IS NULL AS "t",
  
  booland_statefunc(TRUE, TRUE) AS "t",
  NOT booland_statefunc(TRUE, FALSE) AS "t",
  NOT booland_statefunc(FALSE, TRUE) AS "t",
  NOT booland_statefunc(FALSE, FALSE) AS "t"
--# describe
SELECT
  
  
  boolor_statefunc(NULL, NULL)  IS NULL AS "t",
  boolor_statefunc(TRUE, NULL)  IS NULL AS "t",
  boolor_statefunc(FALSE, NULL) IS NULL AS "t",
  boolor_statefunc(NULL, TRUE)  IS NULL AS "t",
  boolor_statefunc(NULL, FALSE) IS NULL AS "t",
  
  boolor_statefunc(TRUE, TRUE) AS "t",
  boolor_statefunc(TRUE, FALSE) AS "t",
  boolor_statefunc(FALSE, TRUE) AS "t",
  NOT boolor_statefunc(FALSE, FALSE) AS "t"
--# describe
SELECT
  BOOL_AND(b1)   AS "n",
  BOOL_OR(b3)    AS "n"
FROM bool_test
--# describe
SELECT
  BOOL_AND(b1)     AS "f",
  BOOL_AND(b2)     AS "t",
  BOOL_AND(b3)     AS "f",
  BOOL_AND(b4)     AS "n",
  BOOL_AND(NOT b2) AS "f",
  BOOL_AND(NOT b3) AS "t"
FROM bool_test
--# describe
SELECT
  EVERY(b1)     AS "f",
  EVERY(b2)     AS "t",
  EVERY(b3)     AS "f",
  EVERY(b4)     AS "n",
  EVERY(NOT b2) AS "f",
  EVERY(NOT b3) AS "t"
FROM bool_test
--# describe
SELECT
  BOOL_OR(b1)      AS "t",
  BOOL_OR(b2)      AS "t",
  BOOL_OR(b3)      AS "f",
  BOOL_OR(b4)      AS "n",
  BOOL_OR(NOT b2)  AS "f",
  BOOL_OR(NOT b3)  AS "t"
FROM bool_test
--# describe
insert into minmaxtest values(11), (12)
--# describe
select min(f1), max(f1) from minmaxtest
--# describe
select distinct min(f1), max(f1) from minmaxtest
--# describe
select f1, (select distinct min(t1.f1) from int4_tbl t1 where t1.f1 = t0.f1)
from int4_tbl t0
--# describe
select f1 from t1 left join t2 using (f1) group by f1
--# describe
select f1 from t1 left join t2 using (f1) group by t1.f1
--# describe
select t1.f1 from t1 left join t2 using (f1) group by t1.f1
--# describe
select t1.f1 from t1 left join t2 using (f1) group by f1
--# describe
select f1, count(*) from
t1 x(x0,x1) left join (t1 left join t2 using(f1)) on (x0 = 0)
group by f1
--# describe
select f2, count(*) from
t1 x(x0,x1) left join (t1 left join t2 using(f2)) on (x0 = 0)
group by f2
--# describe
select array_agg(distinct val)
from (select null as val from generate_series(1, 2))
--# describe
select array_agg(a order by b)
  from (values (1,4),(2,3),(3,1),(4,2)) v(a,b)
--# describe
select array_agg(a order by a)
  from (values (1,4),(2,3),(3,1),(4,2)) v(a,b)
--# describe
select array_agg(a order by a desc)
  from (values (1,4),(2,3),(3,1),(4,2)) v(a,b)
--# describe
select array_agg(b order by a desc)
  from (values (1,4),(2,3),(3,1),(4,2)) v(a,b)
--# describe
select array_agg(distinct a)
  from (values (1),(2),(1),(3),(null),(2)) v(a)
--# describe
select array_agg(distinct a order by a)
  from (values (1),(2),(1),(3),(null),(2)) v(a)
--# describe
select array_agg(distinct a order by a desc)
  from (values (1),(2),(1),(3),(null),(2)) v(a)
--# describe
select array_agg(distinct a order by a desc nulls last)
  from (values (1),(2),(1),(3),(null),(2)) v(a)
--# describe
select aggfstr(a,b,c)
  from (values (1,3,'foo'),(0,null,null),(2,2,'bar'),(3,1,'baz')) v(a,b,c)
--# describe
select aggfns(a,b,c)
  from (values (1,3,'foo'),(0,null,null),(2,2,'bar'),(3,1,'baz')) v(a,b,c)
--# describe
select aggfstr(distinct a,b,c)
  from (values (1,3,'foo'),(0,null,null),(2,2,'bar'),(3,1,'baz')) v(a,b,c),
       generate_series(1,3) i
--# describe
select aggfns(distinct a,b,c)
  from (values (1,3,'foo'),(0,null,null),(2,2,'bar'),(3,1,'baz')) v(a,b,c),
       generate_series(1,3) i
--# describe
select aggfstr(distinct a,b,c order by b)
  from (values (1,3,'foo'),(0,null,null),(2,2,'bar'),(3,1,'baz')) v(a,b,c),
       generate_series(1,3) i
--# describe
select aggfns(distinct a,b,c order by b)
  from (values (1,3,'foo'),(0,null,null),(2,2,'bar'),(3,1,'baz')) v(a,b,c),
       generate_series(1,3) i
--# describe
select aggfns(distinct a,a,c order by c using ~<~,a)
  from (values (1,3,'foo'),(0,null,null),(2,2,'bar'),(3,1,'baz')) v(a,b,c),
       generate_series(1,2) i
--# describe
select aggfns(distinct a,a,c order by c using ~<~)
  from (values (1,3,'foo'),(0,null,null),(2,2,'bar'),(3,1,'baz')) v(a,b,c),
       generate_series(1,2) i
--# describe
select aggfns(distinct a,a,c order by a)
  from (values (1,3,'foo'),(0,null,null),(2,2,'bar'),(3,1,'baz')) v(a,b,c),
       generate_series(1,2) i
--# describe
select aggfns(distinct a,b,c order by a,c using ~<~,b)
  from (values (1,3,'foo'),(0,null,null),(2,2,'bar'),(3,1,'baz')) v(a,b,c),
       generate_series(1,2) i
--# describe
select array_agg(distinct r order by r using <, r using *<)
  from (values (row(-0.0::float8)), (row(0.0::float8))) v(r),
       generate_series(1,2) i
--# describe
select array_agg(distinct r order by r using <, r using *<)
  from (values (row(-0.0::float8)), (row(0.0::float8))) v(r),
       generate_series(1,2) i
--# describe
select array_agg(r order by r using <, r using *<)
  from (values (row(-0.0::float8)), (row(0.0::float8))) v(r)
--# describe
select
    string_agg(distinct 'a', ','),
    sum((
        select sum(1)
        from (values(1)) b(id)
        where a.id = b.id
)) from unnest(array[1]) a(id)
--# describe
select aggfns(distinct a,b,c order by i)
  from (values (1,1,'foo')) v(a,b,c), generate_series(1,2) i
--# describe
select aggfns(distinct a,b,c order by a,b+1)
  from (values (1,1,'foo')) v(a,b,c), generate_series(1,2) i
--# describe
select aggfns(distinct a,b,c order by a,b,i,c)
  from (values (1,1,'foo')) v(a,b,c), generate_series(1,2) i
--# describe
select aggfns(distinct a,a,c order by a,b)
  from (values (1,1,'foo')) v(a,b,c), generate_series(1,2) i
--# describe
select string_agg(a,',') from (values('aaaa'),('bbbb'),('cccc')) g(a)
--# describe
select string_agg(a,',') from (values('aaaa'),(null),('bbbb'),('cccc')) g(a)
--# describe
select string_agg(a,'AB') from (values(null),(null),('bbbb'),('cccc')) g(a)
--# describe
select string_agg(a,',') from (values(null),(null)) g(a)
--# describe
select string_agg(distinct f1, ',' order by f1) from varchar_tbl
--# describe
select string_agg(distinct f1::text, ',' order by f1) from varchar_tbl
--# describe
select string_agg(distinct f1, ',' order by f1::text) from varchar_tbl
--# describe
select string_agg(distinct f1::text, ',' order by f1::text) from varchar_tbl
--# describe
select string_agg(v, '') from bytea_test_table
--# describe
insert into bytea_test_table values(decode('ff','hex'))
--# describe
select string_agg(v, '') from bytea_test_table
--# describe
insert into bytea_test_table values(decode('aa','hex'))
--# describe
select string_agg(v, '') from bytea_test_table
--# describe
select string_agg(v, NULL) from bytea_test_table
--# describe
select string_agg(v, decode('ee', 'hex')) from bytea_test_table
--# describe
select max(foo COLLATE "C") filter (where (bar collate "POSIX") > '0')
from (values ('a', 'b')) AS v(foo,bar)
--# describe
select any_value(v) filter (where v > 2) from (values (1), (2), (3)) as v (v)
--# describe
select (select count(*)
        from (values (1)) t0(inner_c))
from (values (2),(3)) t1(outer_c)
--# describe
select (select count(*) filter (where outer_c <> 0)
        from (values (1)) t0(inner_c))
from (values (2),(3)) t1(outer_c)
--# describe
select (select count(inner_c) filter (where outer_c <> 0)
        from (values (1)) t0(inner_c))
from (values (2),(3)) t1(outer_c)
--# describe
select aggfns(distinct a,b,c order by a,c using ~<~,b) filter (where a > 1)
    from (values (1,3,'foo'),(0,null,null),(2,2,'bar'),(3,1,'baz')) v(a,b,c),
    generate_series(1,2) i
--# describe
select max(0) filter (where b1) from bool_test
--# describe
select (select max(0) filter (where b1)) from bool_test
--# describe
select p, percentile_cont(p) within group (order by x::float8)
from generate_series(1,5) x,
     (values (0::float8),(0.1),(0.25),(0.4),(0.5),(0.6),(0.75),(0.9),(1)) v(p)
group by p order by p
--# describe
select p, percentile_cont(p order by p) within group (order by x)  
from generate_series(1,5) x,
     (values (0::float8),(0.1),(0.25),(0.4),(0.5),(0.6),(0.75),(0.9),(1)) v(p)
group by p order by p
--# describe
select p, sum() within group (order by x::float8)  
from generate_series(1,5) x,
     (values (0::float8),(0.1),(0.25),(0.4),(0.5),(0.6),(0.75),(0.9),(1)) v(p)
group by p order by p
--# describe
select p, percentile_cont(p,p)  
from generate_series(1,5) x,
     (values (0::float8),(0.1),(0.25),(0.4),(0.5),(0.6),(0.75),(0.9),(1)) v(p)
group by p order by p
--# describe
select percentile_cont(0.5) within group (order by b) from aggtest
--# describe
select percentile_cont(0.5) within group (order by b), sum(b) from aggtest
--# describe
select rank(3) within group (order by x)
from (values (1),(1),(2),(2),(3),(3),(4)) v(x)
--# describe
select cume_dist(3) within group (order by x)
from (values (1),(1),(2),(2),(3),(3),(4)) v(x)
--# describe
select percent_rank(3) within group (order by x)
from (values (1),(1),(2),(2),(3),(3),(4),(5)) v(x)
--# describe
select dense_rank(3) within group (order by x)
from (values (1),(1),(2),(2),(3),(3),(4)) v(x)
--# describe
select percentile_cont(array[0,1,0.25,0.75,0.5,1,0.3,0.32,0.35,0.38,0.4]) within group (order by x)
from generate_series(1,6) x
--# describe
select percentile_disc(array[0.25,0.5,0.75]) within group (order by x)
from unnest('{fred,jim,fred,jack,jill,fred,jill,jim,jim,sheila,jim,sheila}'::text[]) u(x)
--# describe
select pg_collation_for(percentile_disc(1) within group (order by x collate "POSIX"))
  from (values ('fred'),('jim')) v(x)
--# describe
select test_rank(3) within group (order by x)
from (values (1),(1),(2),(2),(3),(3),(4)) v(x)
--# describe
select rank(x) within group (order by x) from generate_series(1,5) x
--# describe
select array(select percentile_disc(a) within group (order by x)
               from (values (0.3),(0.7)) v(a) group by a)
  from generate_series(1,5) g(x)
--# describe
select rank(sum(x)) within group (order by x) from generate_series(1,5) x
--# describe
select rank(3) within group (order by x) from (values ('fred'),('jim')) v(x)
--# describe
select rank('fred') within group (order by x) from generate_series(1,5) x
--# describe
select rank('adam'::text collate "C") within group (order by x collate "POSIX")
  from (values ('fred'),('jim')) v(x)
--# describe
select rank('adam'::varchar) within group (order by x) from (values ('fred'),('jim')) v(x)
--# describe
select rank('3') within group (order by x) from generate_series(1,5) x
--# describe
select percent_rank(0) within group (order by x) from generate_series(1,0) x
--# describe
select pg_get_viewdef('aggordview1')
--# describe
select least_agg(q1,q2) from int8_tbl
--# describe
select least_agg(variadic array[q1,q2]) from int8_tbl
--# describe
select cleast_agg(q1,q2) from int8_tbl
--# describe
select cleast_agg(4.5,f1) from int4_tbl
--# describe
select cleast_agg(variadic array[4.5,f1]) from int4_tbl
--# describe
select pg_typeof(cleast_agg(variadic array[4.5,f1])) from int4_tbl
--# describe
select
  percentile_cont(0.5) within group (order by a),
  percentile_disc(0.5) within group (order by a)
from (values(1::float8),(3),(5),(7)) t(a)
--# describe
select
  percentile_cont(0.25) within group (order by a),
  percentile_disc(0.5) within group (order by a)
from (values(1::float8),(3),(5),(7)) t(a)
--# describe
select
  rank(4) within group (order by a),
  dense_rank(4) within group (order by a)
from (values(1),(3),(5),(7)) t(a)
--# describe
INSERT INTO agg_sort_order SELECT i, i FROM generate_series(1,100)i
--# describe
SELECT dense_rank(x) WITHIN GROUP (ORDER BY x) FROM (VALUES (1),(1),(2),(2),(3),(3)) v(x) GROUP BY (x) ORDER BY 1
--# describe
SELECT min(x ORDER BY y) FROM (VALUES(1, NULL)) AS d(x,y)
--# describe
SELECT min(x ORDER BY y) FROM (VALUES(1, 2)) AS d(x,y)
--# describe
select v||'a', case v||'a' when 'aa' then 1 else 0 end, count(*)
  from unnest(array['a','b']) u(v)
 group by v||'a' order by 1
--# describe
select v||'a', case when v||'a' = 'aa' then 1 else 0 end, count(*)
  from unnest(array['a','b']) u(v)
 group by v||'a' order by 1

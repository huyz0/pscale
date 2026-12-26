create table t (a int primary key, b text, c numeric(10,2), d boolean, e bigint, f float8, g varchar(20), h date, i smallint, j timestamp, k char(5), r real);
create table u (x int, y text, z numeric, primary key (x, y));
create table v (id bigint primary key, a int not null, s varchar(10) default 'none', n numeric(6,3));
create table w (a int, b text, c int);
create table "Mixed" ("Col" int, other text);
create schema s2;
create table s2.t (a int8, q text);
create index t_b on t (b);
create index v_a on v (a);
--# describe
select nope from t
--# describe
select t.nope from t
--# describe
select a from nope
--# describe
select a from s9.t
--# describe
select * from s9.t
--# describe
select x from t
--# describe
select a from t, w
--# describe
select b from t join w on true
--# describe
select t.a from t as x
--# describe
select a from t where nope = 1
--# describe
select a from t order by nope
--# describe
select a from t group by nope
--# describe
select count(nope) from t
--# describe
select a, b from t group by a
--# describe
select b, count(*) from t group by a
--# describe
select a from t having count(*) > 1
--# describe
select a from t where count(*) > 1
--# describe
select sum(count(*)) from t
--# describe
select a from t group by count(*)
--# describe
select sum(a) from t group by 1
--# describe
select a from t order by count(*)
--# describe
select a, count(*) from t
--# describe
select max(a), b from t
--# describe
select avg(b) from t
--# describe
select sum(b) from t
--# describe
select sum(d) from t
--# describe
select avg(h) from t
--# describe
select bool_and(a) from t
--# describe
select a + b from t
--# describe
select a + 'x' from t
--# describe
select b + 1 from t
--# describe
select a = b from t
--# describe
select d + 1 from t
--# describe
select h + j from t
--# describe
select b * g from t
--# describe
select - b from t
--# describe
select not a from t
--# describe
select a from t where a
--# describe
select a from t where b
--# describe
select a from t where 1
--# describe
select a from t where null::int
--# describe
select case when a then 1 end from t
--# describe
select case when d then 1 else 'x' end from t
--# describe
select case when d then a else b end from t
--# describe
select case a when 'x' then 1 end from t
--# describe
select coalesce(a, b) from t
--# describe
select coalesce(a, 'x') from t
--# describe
select nullif(a, b) from t
--# describe
select a in (b) from t
--# describe
select a in ('x') from t
--# describe
select a between b and c from t
--# describe
select b like 1 from t
--# describe
select abs(b) from t
--# describe
select abs() from t
--# describe
select abs(a, a) from t
--# describe
select upper(a) from t
--# describe
select nosuchfunc(a) from t
--# describe
select length(a) from t
--# describe
select round(b) from t
--# describe
select sqrt(b) from t
--# describe
select substr(b) from t
--# describe
select substr(a, 1) from t
--# describe
select count(*, a) from t
--# describe
select count(a, b) from t
--# describe
select sum(a, a) from t
--# describe
select a::date from t
--# describe
select h::int from t
--# describe
select d::int8 from t
--# describe
select b::bytea::int from t
--# describe
select 'x'::nosuchtype
--# describe
select a::nosuchtype from t
--# describe
select cast(a as nosuch) from t
--# describe
select 1::varchar(0)
--# describe
select 1::numeric(1001)
--# describe
select 1::numeric(5,6)
--# describe
select 1::numeric(0)
--# describe
select 1::char(0)
--# describe
select $1
--# describe
select $1 from t
--# describe
select a from t where $1
--# describe
select a from t where $1 = $2
--# describe
select a from t where a = $1 and b = $1
--# describe
select a from t where a = $1 or $1 = b
--# describe
select $1 + $2
--# describe
select a from t limit 'x'
--# describe
select a from t limit a
--# describe
select a from t offset b
--# describe
select a from t limit count(*)
--# describe
select distinct b from t order by a
--# describe
select distinct on (b) a, b from t order by a
--# describe
select a from t order by 0
--# describe
select a from t order by 3
--# describe
select a from t group by 5
--# describe
select a from t group by 0
--# describe
select a, b from t order by 1, 9
--# describe
insert into t (nope) values (1)
--# describe
insert into t (a, a) values (1, 2)
--# describe
insert into t (a) values (1, 2)
--# describe
insert into t (a, b) values (1)
--# describe
insert into t values (1, 'x', 1, true, 1, 1, 'x', '2024-01-01', 1, '2024-01-01', 'x', 1, 99)
--# describe
insert into t (a) values ('x'::text)
--# describe
insert into t (a) values (true)
--# describe
insert into t (h) values (1)
--# describe
insert into t (d) values (1)
--# describe
insert into t (a) select b from t
--# describe
insert into t (a, b) select 1
--# describe
insert into nope values (1)
--# describe
insert into t (a) values (1) returning nope
--# describe
insert into t (a) values (1) returning count(*)
--# describe
insert into v (id, a) values (1)
--# describe
update t set nope = 1
--# describe
update t set a = 1, a = 2
--# describe
update t set a = 'x'::text
--# describe
update t set d = 1
--# describe
update t set h = a
--# describe
update nope set a = 1
--# describe
update t set a = 1 where nope
--# describe
update t set a = 1 where a
--# describe
update t set a = 1 returning nope
--# describe
update t set a = count(*)
--# describe
update t set a = 1 where count(*) > 1
--# describe
update t set t.a = 1
--# describe
delete from nope
--# describe
delete from t where nope = 1
--# describe
delete from t where b
--# describe
delete from t returning nope
--# describe
delete from t where sum(a) > 1
--# describe
select a from t where a in (select x, y from u)
--# describe
select a from t where a = (select x, y from u)
--# describe
select (select x, y from u)
--# describe
select a from t where a in (select y from u)
--# describe
select a from t where exists (select nope from u)
--# describe
select a from t where b = any (select x from u)
--# describe
select a from t where a > all (select y from u)
--# describe
select (select nope)
--# describe
select * from t join u on nope
--# describe
select * from t join u on t.a
--# describe
select * from t join u on a = y
--# describe
select * from t join w using (nope)
--# describe
select * from t join w using (a, a)
--# describe
select * from t join u using (x)
--# describe
select * from t join v using (a) join w using (a)
--# describe
select * from t, t
--# describe
select * from t a, u a
--# describe
select * from t natural join t
--# describe
select * from (select a from t)
--# describe
select * from (select a, b from t) s (p, q, r)
--# describe
select * from t as x (p, q, r, s, tt, uu, vv, ww, xx, yy, zz, aa, bb)
--# describe
select * from (values (1), ('x')) v
--# describe
select * from (values (1, 2), (3)) v
--# describe
values (1, 2), (3)
--# describe
values (1), ('x'::text)
--# describe
values (a)
--# describe
select 1 from t where a = 1 group by b having a > 1
--# describe
select b from t group by b order by a
--# describe
select a + 1 from t group by a + 2
--# describe
select count(*) from t group by a order by b
--# describe
select avg(a) filter (where a) from t
--# describe
select count(*) filter (where nope) from t
--# describe
select sum(a) filter (where count(*) > 1) from t
--# describe
select count(distinct *) from t
--# describe
select a from t where a = 1 and b
--# describe
select a from t where d and a
--# describe
select a from t where not b
--# describe
select a from t where a is true
--# describe
select a from t where b is unknown
--# describe
selec a from t
--# describe
select a from t wher a = 1
--# describe
select a,, b from t
--# describe
select a from t where
--# describe
select (a from t
--# describe
select a from t)
--# describe
select 'unterminated
--# describe
select a from t order by
--# describe
select * from t join u
--# describe
insert into t values
--# describe
update t set
--# describe
delete t
--# describe
select a from t limit 1 limit 2
--# describe
select from from t
--# describe
select a b c from t
--# describe
select 1 +
--# describe
select a from t group
--# describe
select * from t where a = = 1
--# describe
select a::int[ from t
--# describe
select 1 order by 1 order by 1
--# describe
select a from t where a ==== b
--# describe
select a from t where (((((a = 1)))
--# describe
select count(*)) from t
--# describe
select $0
--# describe
select a from t where a = $0
--# describe
select 'x'::int
--# describe
select '99999999999'::int
--# describe
select '2024-13-01'::date
--# describe
select 'notadate'::date
--# describe
select '2024-01-01 25:00'::timestamp
--# describe
select 'maybe'::bool
--# describe
select '1.5'::int
--# describe
select '70000'::int2
--# describe
select 'abc'::numeric
--# describe
select a from t where a = 'x'
--# describe
select a from t where h = 'yesterday-ish'
--# describe
insert into t (a) values ('x')
--# describe
insert into t (a, i) values (1, '99999')
--# describe
update t set c = 'abc'
--# describe
select 1 / 0
--# describe
select 1 % 0
--# describe
select 2147483647 + 1
--# describe
select 'abc'::varchar(2)::text
--# describe
select a from t where $1 is null
--# describe
select count(*) from t where $1 is not null
--# describe
select a from t where $2 = a
--# describe
select a from t where a = $1::int and $1 is null
--# describe
select b, (select max(x) from u where u.x = t.a) from t group by b
--# describe
select (select a) from t group by b
--# describe
select a from t where a <-> any (select x from u)
--# describe
select a from t where a + any (select x from u)
--# describe
select upper(distinct b) from t
--# describe
select upper(b) filter (where true) from t
--# describe
select upper(b order by b) from t
--# describe
select sum(*) from t
--# describe
select upper(*) from t
--# describe
select count(*) filter (where a) from t
--# describe
insert into t (a) values (1) returning sum(a)
--# describe
update t set a = default where a = sum(a)
--# describe
insert into t (a, b) select 1, 2, 3
--# describe
insert into t (a, b) values (1, 2, 3)
--# describe
values (1) order by 2
--# describe
select a from t join w on t.a = w.a join u using (a)
--# describe
select a from t where a in (select x from u where y = $1 and x = $1)
--# describe
select max(a, b) from t
--# describe
select count(distinct) from t
--# describe
select a from t group by a order by count(b, a)
--# describe
select * from t where a = (select x from u) and b = (select x from u)
--# describe
select * from t join w using (b, nope)
--# describe
select 1 from t where a = all (select y from u)
--# describe
select coalesce(a, h) from t
--# describe
select case when d then h else j end from t
--# describe
select case when d then h else 1 end from t
--# describe
select nullif(h, 1) from t
--# describe
select greatest(a, b) from t
--# describe
select a from t where b in (1, 2)
--# describe
select a from t where a in (1, 'x')
--# describe
select a from t where a between 'x' and 2
--# describe
select a from t where a like b
--# describe
select a from t where d is true and a
--# describe
update t set a = a + 'x'
--# describe
insert into t (a, h) values (1, 1)
--# describe
insert into v (id, a, n) values (1, 2, 'x'::text)
--# describe
delete from t using u where t.a = u.x
--# describe
update t set b = 'x' from u where t.a = u.x
--# describe
select a from t for update of u
--# describe
select * from t, (select a from t) s where a = 1
--# describe
select t.a from t, t
--# describe
select a from t where a = $1::nosuchtype
--# describe
select abs($1)
--# describe
select upper($1)
--# describe
select a from t limit $1::text
--# describe
select * from s2.nope
--# describe
insert into s2.nope values (1)
--# describe
select * from t natural join (select 1 as a, 'x' as a) s
--# describe
select 1 from t group by b having sum(a) > 'x'
--# describe
select a from t where exists (select 1 from u group by nope)
--# describe
select b, sum(a) over (partition by b) from t group by b
--# describe
select row_number(1) from t
--# describe
select lag() from t
--# describe
select rank(1) from t
--# describe
select rank() from t
--# describe
select row_number() filter (where true) from t
--# describe
select row_number() over (), count(*) from t group by 1
--# describe
select sum(distinct a::text order by a) from t
--# describe
select a from t offset count(*)
--# describe
select a from t offset row_number() over ()
--# describe
select a from t where row_number() over () > 1
--# describe
select count(*) from t having row_number() over () > 1
--# describe
select abs(a) over () from t
--# describe
select a from t where nosuch = 1 union select 1
--# describe
select 1 union select nosuch from t
--# describe
select aa from t
--# describe
select t.aa from t
--# describe
select x.a from t x, (select t.a) s
--# describe
select * from t x, (select a) s
--# describe
select * from t, u where xx = 1
--# describe
select string_agg(b order by a, ',') from t
--# describe
select - 'x'::text
--# describe
select * from t x, w y, (select a) s
--# describe
select aa from t x, w y
--# describe
select aa from t x, w y, u z
--# describe
select xx.c from t x
--# describe
select * from t x where exists (select 1 from t y where t.a = 1)
--# describe
select * from t x, u join t y on t.a = 1
--# describe
select * from t x, u join t y on x.a = 1
--# describe
select * from t full join (select t.a) s on true
--# describe
select * from t right join (select b) s on true
--# describe
select * from t left join (select b) s on true
--# describe
select a from t where sum(distinct a) over () > 1
--# describe
select first_value(a order by b) over () from t
--# describe
select row_number() filter (where true) over () from t
--# describe
select count() over () from t
--# describe
select sum(row_number() over ()) over () from t
--# describe
select a, row_number() over () from t group by 2
--# describe
select nosuch.abs(1)
--# describe
select public.abs(a, 'x') from t
--# describe
select 1 operator(nosuch.+) 1
--# describe
select 1::nosuch.int4
--# describe
select 1::public.int4
--# describe
select * from nosuch.t
--# describe
select a from t where a + 1
--# describe
select a from t where b || 'x'
--# describe
select a from t where -a
--# describe
select a from t where d and a
--# describe
select a from t where a is null and a
--# describe
select a from t where (a = 1 or d)::int
--# describe
select a from t where (a is null)::int
--# describe
select a from t where (d is true)::int
--# describe
select a from t where (a in (select x from u))::int
--# describe
select a from t where not a
--# describe
select a from t where (d and d)::int
--# describe
select case when a then 1 end from t
--# describe
select a from t where abs(a)
--# describe
select a from t where case when d then 1 end
--# describe
select a from t where coalesce(a, 1)
--# describe
select a from t where greatest(a, 1)
--# describe
select a from t where a
--# describe
select 1 from t where $1::int4 + 1
--# describe
select 1 from t limit d
--# describe
insert into w (a) values (1, 2)
--# describe
insert into w (a) select 1, 2
--# describe
select rank(1)
--# describe
select percent_rank(1, 2) from t
--# describe
select now(*)
--# describe
select lower(*)
--# describe
select row_number(*)
--# describe
select a from t where (a, b) in (select x from u)
--# describe
select a from t where row(a) in (select x, z from u)
--# describe
select a from t where a in (select x, z from u)
--# describe
select a from t where a in (select from u)
--# describe
insert into w overriding user value values (1)
--# describe
insert into w overriding system value values (1)
--# describe
insert into w select 'x'::text, 1
--# describe
insert into w values ('x'::text, 'y', 2)
--# describe
select * from t join (select 'x'::text as a) s using (a)
--# describe
select x, count(*) from (select 1 as x, 2 as y) group by y
--# describe
select column1, count(*) from (values (1, 2)) group by column2
--# describe
select t.b, t.a from t group by t.b
--# describe
select * from w group by a
--# describe
select 1, w.* from w group by a
--# describe
select t.zz from t, (select 1 as zz) longname
--# describe
select t.zz from t, (select 1 as zz) lo
--# describe
select * from t full join generate_series(1, t.a) s on true
--# describe
select * from t right join generate_series(1, a) s on true
--# describe
select * from t full join generate_series(1, zz) s on true
--# describe
select * from t full join generate_series(1, nosuch.a) s on true
--# describe
select (select x.bb from t x) from t x
--# describe
select (select y.bb from t x) from t y
--# describe
select (select x.bb from w x) from t x
--# describe
select q.p, count(*) from (select 1 as x, 2 as y) q (p, r) group by q.r
--# describe
select distinct on (a) a, a from t order by 2
--# describe
select distinct on (a + 0) a + 0, a + 0 from t order by 2
--# describe
select * from t for key share of nosuch
--# describe
select * from t for share of nosuch
--# describe
select * from t for no key update of nosuch
--# describe
select * from t for update of nosuch
--# describe
select a x, b x from t order by x
--# describe
select q.abcdef from (select 1 as abcxyz) q
--# describe
select * from t, generate_series(1, t.bb) g
--# describe
select t.b || w.b from t, w group by t.b
--# describe
select a, count(*) from t join (select 1::int8 as a) s using (a) group by t.b
--# describe
select a, count(*) from t left join (select 1::int8 as a) s using (a) group by t.b
--# describe
select a, count(*) from t right join (select 1::int8 as a) s using (a) group by t.b
--# describe
select a, count(*) from (select 1::int8 as a) s join t using (a) group by t.b
--# describe
select lag(a, 1, 'x'::text) over () from t
--# describe
update t set (b) = (1, 2)
--# describe
update t set t = 1
--# describe
select coalesce((select t.a from t limit 1), t.a) from t group by b
--# describe
select j.* from (t join u on true) j group by b
--# describe
select j.a from (t join u on true) j group by b
--# describe
select nosuch.t.a from t x
--# describe
select public.t.a from t x
--# describe
select s2.t.a from t x
--# describe
select * from t join w using (a, nosuch)
--# describe
select * from t join (select 1 as a, 1.5 as b) d using (b, a)
--# describe
select concat($1) from t
--# describe
select format($1, $2)
--# describe
select num_nulls(a, $1) from t
--# describe
select concat_ws($1, a, $2) from t
--# describe
select count($1) from t
--# describe
select normalize('a')
--# describe
select 'a' is normalized
--# describe
select random_normal()
--# describe
select convert_from('\x61', 'UTF8')
--# describe
select convert_to('a', 'UTF8')
--# describe
select convert('\x61', 'UTF8', 'LATIN1')
--# describe
select setseed(0.5)
--# describe
select length('a'::bytea, 'UTF8')
--# describe
select concat($1), $1::int4
--# describe
select concat($1) || $1
--# describe
select count(distinct $1), $1::int4 from t
--# describe
select $1::int4, count($1)
--# describe
select a from t where $1 is null or $1 = a
--# describe
select num_nulls(1, $2, $1), $1::int4
--# describe
select stddev(c) from t
--# describe
select corr(a) from t
--# describe
select corr(a, c) from t
--# describe
select corr(a, sum(b)) from t
--# describe
select bit_and(d) from t
--# describe
select any_value(*) from t
--# describe
select regr_count(a, b, a) from t
--# describe
select variance(a, b) from t
--# describe
select a, corr(a, b) from t
--# describe
select corr(a, sum(e)) from t
--# describe
select sum(sum(sum(a))) from t
--# describe
select sum(nope(a)) from t
--# describe
select corr(distinct a, e) from t
--# describe
select public.f(1, a => 1)
--# describe
select lag(a => 1) over () from t
--# describe
select row_number(a => 1) over () from t
--# describe
select row_number(a => 1) from t
--# describe
select sum(count(x => 1)) from t
--# describe
select * from generate_series(1, stop => 2)
--# describe
select * from make_interval(days => 1, days => 2)
--# describe
select * from t where generate_series(1, 2) > 1
--# describe
select a from t group by a having generate_series(1, 2) > 1
--# describe
select sum(generate_series(1, 2)) from t
--# describe
select case when true then generate_series(1, 2) end
--# describe
select coalesce(generate_series(1, 2), 1)
--# describe
select 1 limit generate_series(1, 2)
--# describe
select * from t join t t2 on generate_series(1, 2) > t.a
--# describe
select * from generate_series(1, 2) + 1
--# describe
select * from generate_series(1, generate_series(1, 2))
--# describe
select * from upper(unnest(array['a']))
--# describe
select * from t, (select 1 from unnest(array[t.a])) q
--# describe
select * from unnest(array[1]) as x(a, b)
--# describe
select * from generate_series(1, 2) as x(a int)
--# describe
update t set a = generate_series(1, 2)
--# describe
insert into t (a) values (generate_series(1, 2)), (3)
--# describe
select * from unnest('a')
--# describe
select * from unnest(array[1], 2)
--# describe
delete from t returning generate_series(1, 2)
--# describe
select b ~ 1 from t
--# describe
select a from t where a ~ b
--# describe
select a from t where b similar to 1
--# describe
select regexp_replace(b, 'x') from t
--# describe
select w from jsonb_each('{}') v
--# describe
select v.x from json_array_elements('[]') v
--# describe
select value from json_array_elements('[]') a, json_array_elements('[]') b
--# describe
select * from json_each()
--# describe
select * from json_each(1)
--# describe
select * from json_each('{}'::jsonb)
--# describe
select * from json_each('{}') as x(a, b, c)
--# describe
select * from jsonb_array_elements('[]') as x(a, b)
--# describe
select * from upper(json_each_text('{"a": "b"}'))
--# describe
select k from json_each('{}') as e(k), json_object_keys('{}') k
--# describe
select v.value from jsonb_array_elements('[]') as v(x)
--# describe
select * from json_each('{}') as x(a int, b int)
--# describe
select a from t where json_object_keys('{}') = b
--# describe
select * from json_to_record('{}')
--# describe
select * from json_to_record('{}') as x
--# describe
select * from json_to_record('{}') as x(a, b)
--# describe
select * from rows from (json_to_recordset('[]'))
--# describe
select * from rows from (json_to_recordset('[]') as (a int), jsonb_to_record('{}'))
--# describe
select * from json_to_record('{}') as x(a int, b text, a int)
--# describe
select * from json_to_record('{}') as x(a int, b nosuch)
--# describe
select * from json_to_record('{}') as x(a int, b varchar(0))
--# describe
select * from json_to_record('{}') as x(a void)
--# describe
select * from json_to_record('{}') as x(a int, a nosuch)
--# describe
select * from rows from (json_to_record('{}'), json_to_record('{}')) as x(a int)
--# describe
select * from rows from (json_to_record('{}') as (a int)) as x(b int)
--# describe
select * from rows from (json_to_record('{}') as (a int)) as x(b, c)
--# describe
select * from rows from (json_to_record('{}') as (a int), generate_series(1, 2) as (b int)) x
--# describe
select * from rows from (json_each('{}') as (a int)) x
--# describe
select * from unnest(array[1], array[2]) as x(a int, b int)
--# describe
select * from json_to_record('{}') with ordinality as x(a int)
--# describe
select * from json_to_record(1) as x(a int)
--# describe
select * from json_to_record('{}', 1) as x(a int)
--# describe
select b from json_to_record('{}') as x(a int)
--# describe
select x + 1 from json_to_record('{}') as x(a int)
--# describe
select * from json_to_record('{') as x(a int)
--# describe
select a from json_to_record('{}') as x(a int), json_to_record('{}') as y(a int)
--# describe
select json_to_record('{}')
--# describe
select * from json_to_record(json_to_record('{}')) as x(a int)
--# describe
select * from upper('a') as x(a text)
--# describe
select * from json_to_record('{}') as x(a setof int)
--# describe
select * from json_to_record('{}') as x(c0 int, c1 int, c2 int, c3 int, c4 int, c5 int, c6 int, c7 int, c8 int, c9 int, c10 int, c11 int, c12 int, c13 int, c14 int, c15 int, c16 int, c17 int, c18 int, c19 int, c20 int, c21 int, c22 int, c23 int, c24 int, c25 int, c26 int, c27 int, c28 int, c29 int, c30 int, c31 int, c32 int, c33 int, c34 int, c35 int, c36 int, c37 int, c38 int, c39 int, c40 int, c41 int, c42 int, c43 int, c44 int, c45 int, c46 int, c47 int, c48 int, c49 int, c50 int, c51 int, c52 int, c53 int, c54 int, c55 int, c56 int, c57 int, c58 int, c59 int, c60 int, c61 int, c62 int, c63 int, c64 int, c65 int, c66 int, c67 int, c68 int, c69 int, c70 int, c71 int, c72 int, c73 int, c74 int, c75 int, c76 int, c77 int, c78 int, c79 int, c80 int, c81 int, c82 int, c83 int, c84 int, c85 int, c86 int, c87 int, c88 int, c89 int, c90 int, c91 int, c92 int, c93 int, c94 int, c95 int, c96 int, c97 int, c98 int, c99 int, c100 int, c101 int, c102 int, c103 int, c104 int, c105 int, c106 int, c107 int, c108 int, c109 int, c110 int, c111 int, c112 int, c113 int, c114 int, c115 int, c116 int, c117 int, c118 int, c119 int, c120 int, c121 int, c122 int, c123 int, c124 int, c125 int, c126 int, c127 int, c128 int, c129 int, c130 int, c131 int, c132 int, c133 int, c134 int, c135 int, c136 int, c137 int, c138 int, c139 int, c140 int, c141 int, c142 int, c143 int, c144 int, c145 int, c146 int, c147 int, c148 int, c149 int, c150 int, c151 int, c152 int, c153 int, c154 int, c155 int, c156 int, c157 int, c158 int, c159 int, c160 int, c161 int, c162 int, c163 int, c164 int, c165 int, c166 int, c167 int, c168 int, c169 int, c170 int, c171 int, c172 int, c173 int, c174 int, c175 int, c176 int, c177 int, c178 int, c179 int, c180 int, c181 int, c182 int, c183 int, c184 int, c185 int, c186 int, c187 int, c188 int, c189 int, c190 int, c191 int, c192 int, c193 int, c194 int, c195 int, c196 int, c197 int, c198 int, c199 int, c200 int, c201 int, c202 int, c203 int, c204 int, c205 int, c206 int, c207 int, c208 int, c209 int, c210 int, c211 int, c212 int, c213 int, c214 int, c215 int, c216 int, c217 int, c218 int, c219 int, c220 int, c221 int, c222 int, c223 int, c224 int, c225 int, c226 int, c227 int, c228 int, c229 int, c230 int, c231 int, c232 int, c233 int, c234 int, c235 int, c236 int, c237 int, c238 int, c239 int, c240 int, c241 int, c242 int, c243 int, c244 int, c245 int, c246 int, c247 int, c248 int, c249 int, c250 int, c251 int, c252 int, c253 int, c254 int, c255 int, c256 int, c257 int, c258 int, c259 int, c260 int, c261 int, c262 int, c263 int, c264 int, c265 int, c266 int, c267 int, c268 int, c269 int, c270 int, c271 int, c272 int, c273 int, c274 int, c275 int, c276 int, c277 int, c278 int, c279 int, c280 int, c281 int, c282 int, c283 int, c284 int, c285 int, c286 int, c287 int, c288 int, c289 int, c290 int, c291 int, c292 int, c293 int, c294 int, c295 int, c296 int, c297 int, c298 int, c299 int, c300 int, c301 int, c302 int, c303 int, c304 int, c305 int, c306 int, c307 int, c308 int, c309 int, c310 int, c311 int, c312 int, c313 int, c314 int, c315 int, c316 int, c317 int, c318 int, c319 int, c320 int, c321 int, c322 int, c323 int, c324 int, c325 int, c326 int, c327 int, c328 int, c329 int, c330 int, c331 int, c332 int, c333 int, c334 int, c335 int, c336 int, c337 int, c338 int, c339 int, c340 int, c341 int, c342 int, c343 int, c344 int, c345 int, c346 int, c347 int, c348 int, c349 int, c350 int, c351 int, c352 int, c353 int, c354 int, c355 int, c356 int, c357 int, c358 int, c359 int, c360 int, c361 int, c362 int, c363 int, c364 int, c365 int, c366 int, c367 int, c368 int, c369 int, c370 int, c371 int, c372 int, c373 int, c374 int, c375 int, c376 int, c377 int, c378 int, c379 int, c380 int, c381 int, c382 int, c383 int, c384 int, c385 int, c386 int, c387 int, c388 int, c389 int, c390 int, c391 int, c392 int, c393 int, c394 int, c395 int, c396 int, c397 int, c398 int, c399 int, c400 int, c401 int, c402 int, c403 int, c404 int, c405 int, c406 int, c407 int, c408 int, c409 int, c410 int, c411 int, c412 int, c413 int, c414 int, c415 int, c416 int, c417 int, c418 int, c419 int, c420 int, c421 int, c422 int, c423 int, c424 int, c425 int, c426 int, c427 int, c428 int, c429 int, c430 int, c431 int, c432 int, c433 int, c434 int, c435 int, c436 int, c437 int, c438 int, c439 int, c440 int, c441 int, c442 int, c443 int, c444 int, c445 int, c446 int, c447 int, c448 int, c449 int, c450 int, c451 int, c452 int, c453 int, c454 int, c455 int, c456 int, c457 int, c458 int, c459 int, c460 int, c461 int, c462 int, c463 int, c464 int, c465 int, c466 int, c467 int, c468 int, c469 int, c470 int, c471 int, c472 int, c473 int, c474 int, c475 int, c476 int, c477 int, c478 int, c479 int, c480 int, c481 int, c482 int, c483 int, c484 int, c485 int, c486 int, c487 int, c488 int, c489 int, c490 int, c491 int, c492 int, c493 int, c494 int, c495 int, c496 int, c497 int, c498 int, c499 int, c500 int, c501 int, c502 int, c503 int, c504 int, c505 int, c506 int, c507 int, c508 int, c509 int, c510 int, c511 int, c512 int, c513 int, c514 int, c515 int, c516 int, c517 int, c518 int, c519 int, c520 int, c521 int, c522 int, c523 int, c524 int, c525 int, c526 int, c527 int, c528 int, c529 int, c530 int, c531 int, c532 int, c533 int, c534 int, c535 int, c536 int, c537 int, c538 int, c539 int, c540 int, c541 int, c542 int, c543 int, c544 int, c545 int, c546 int, c547 int, c548 int, c549 int, c550 int, c551 int, c552 int, c553 int, c554 int, c555 int, c556 int, c557 int, c558 int, c559 int, c560 int, c561 int, c562 int, c563 int, c564 int, c565 int, c566 int, c567 int, c568 int, c569 int, c570 int, c571 int, c572 int, c573 int, c574 int, c575 int, c576 int, c577 int, c578 int, c579 int, c580 int, c581 int, c582 int, c583 int, c584 int, c585 int, c586 int, c587 int, c588 int, c589 int, c590 int, c591 int, c592 int, c593 int, c594 int, c595 int, c596 int, c597 int, c598 int, c599 int, c600 int, c601 int, c602 int, c603 int, c604 int, c605 int, c606 int, c607 int, c608 int, c609 int, c610 int, c611 int, c612 int, c613 int, c614 int, c615 int, c616 int, c617 int, c618 int, c619 int, c620 int, c621 int, c622 int, c623 int, c624 int, c625 int, c626 int, c627 int, c628 int, c629 int, c630 int, c631 int, c632 int, c633 int, c634 int, c635 int, c636 int, c637 int, c638 int, c639 int, c640 int, c641 int, c642 int, c643 int, c644 int, c645 int, c646 int, c647 int, c648 int, c649 int, c650 int, c651 int, c652 int, c653 int, c654 int, c655 int, c656 int, c657 int, c658 int, c659 int, c660 int, c661 int, c662 int, c663 int, c664 int, c665 int, c666 int, c667 int, c668 int, c669 int, c670 int, c671 int, c672 int, c673 int, c674 int, c675 int, c676 int, c677 int, c678 int, c679 int, c680 int, c681 int, c682 int, c683 int, c684 int, c685 int, c686 int, c687 int, c688 int, c689 int, c690 int, c691 int, c692 int, c693 int, c694 int, c695 int, c696 int, c697 int, c698 int, c699 int, c700 int, c701 int, c702 int, c703 int, c704 int, c705 int, c706 int, c707 int, c708 int, c709 int, c710 int, c711 int, c712 int, c713 int, c714 int, c715 int, c716 int, c717 int, c718 int, c719 int, c720 int, c721 int, c722 int, c723 int, c724 int, c725 int, c726 int, c727 int, c728 int, c729 int, c730 int, c731 int, c732 int, c733 int, c734 int, c735 int, c736 int, c737 int, c738 int, c739 int, c740 int, c741 int, c742 int, c743 int, c744 int, c745 int, c746 int, c747 int, c748 int, c749 int, c750 int, c751 int, c752 int, c753 int, c754 int, c755 int, c756 int, c757 int, c758 int, c759 int, c760 int, c761 int, c762 int, c763 int, c764 int, c765 int, c766 int, c767 int, c768 int, c769 int, c770 int, c771 int, c772 int, c773 int, c774 int, c775 int, c776 int, c777 int, c778 int, c779 int, c780 int, c781 int, c782 int, c783 int, c784 int, c785 int, c786 int, c787 int, c788 int, c789 int, c790 int, c791 int, c792 int, c793 int, c794 int, c795 int, c796 int, c797 int, c798 int, c799 int, c800 int, c801 int, c802 int, c803 int, c804 int, c805 int, c806 int, c807 int, c808 int, c809 int, c810 int, c811 int, c812 int, c813 int, c814 int, c815 int, c816 int, c817 int, c818 int, c819 int, c820 int, c821 int, c822 int, c823 int, c824 int, c825 int, c826 int, c827 int, c828 int, c829 int, c830 int, c831 int, c832 int, c833 int, c834 int, c835 int, c836 int, c837 int, c838 int, c839 int, c840 int, c841 int, c842 int, c843 int, c844 int, c845 int, c846 int, c847 int, c848 int, c849 int, c850 int, c851 int, c852 int, c853 int, c854 int, c855 int, c856 int, c857 int, c858 int, c859 int, c860 int, c861 int, c862 int, c863 int, c864 int, c865 int, c866 int, c867 int, c868 int, c869 int, c870 int, c871 int, c872 int, c873 int, c874 int, c875 int, c876 int, c877 int, c878 int, c879 int, c880 int, c881 int, c882 int, c883 int, c884 int, c885 int, c886 int, c887 int, c888 int, c889 int, c890 int, c891 int, c892 int, c893 int, c894 int, c895 int, c896 int, c897 int, c898 int, c899 int, c900 int, c901 int, c902 int, c903 int, c904 int, c905 int, c906 int, c907 int, c908 int, c909 int, c910 int, c911 int, c912 int, c913 int, c914 int, c915 int, c916 int, c917 int, c918 int, c919 int, c920 int, c921 int, c922 int, c923 int, c924 int, c925 int, c926 int, c927 int, c928 int, c929 int, c930 int, c931 int, c932 int, c933 int, c934 int, c935 int, c936 int, c937 int, c938 int, c939 int, c940 int, c941 int, c942 int, c943 int, c944 int, c945 int, c946 int, c947 int, c948 int, c949 int, c950 int, c951 int, c952 int, c953 int, c954 int, c955 int, c956 int, c957 int, c958 int, c959 int, c960 int, c961 int, c962 int, c963 int, c964 int, c965 int, c966 int, c967 int, c968 int, c969 int, c970 int, c971 int, c972 int, c973 int, c974 int, c975 int, c976 int, c977 int, c978 int, c979 int, c980 int, c981 int, c982 int, c983 int, c984 int, c985 int, c986 int, c987 int, c988 int, c989 int, c990 int, c991 int, c992 int, c993 int, c994 int, c995 int, c996 int, c997 int, c998 int, c999 int, c1000 int, c1001 int, c1002 int, c1003 int, c1004 int, c1005 int, c1006 int, c1007 int, c1008 int, c1009 int, c1010 int, c1011 int, c1012 int, c1013 int, c1014 int, c1015 int, c1016 int, c1017 int, c1018 int, c1019 int, c1020 int, c1021 int, c1022 int, c1023 int, c1024 int, c1025 int, c1026 int, c1027 int, c1028 int, c1029 int, c1030 int, c1031 int, c1032 int, c1033 int, c1034 int, c1035 int, c1036 int, c1037 int, c1038 int, c1039 int, c1040 int, c1041 int, c1042 int, c1043 int, c1044 int, c1045 int, c1046 int, c1047 int, c1048 int, c1049 int, c1050 int, c1051 int, c1052 int, c1053 int, c1054 int, c1055 int, c1056 int, c1057 int, c1058 int, c1059 int, c1060 int, c1061 int, c1062 int, c1063 int, c1064 int, c1065 int, c1066 int, c1067 int, c1068 int, c1069 int, c1070 int, c1071 int, c1072 int, c1073 int, c1074 int, c1075 int, c1076 int, c1077 int, c1078 int, c1079 int, c1080 int, c1081 int, c1082 int, c1083 int, c1084 int, c1085 int, c1086 int, c1087 int, c1088 int, c1089 int, c1090 int, c1091 int, c1092 int, c1093 int, c1094 int, c1095 int, c1096 int, c1097 int, c1098 int, c1099 int, c1100 int, c1101 int, c1102 int, c1103 int, c1104 int, c1105 int, c1106 int, c1107 int, c1108 int, c1109 int, c1110 int, c1111 int, c1112 int, c1113 int, c1114 int, c1115 int, c1116 int, c1117 int, c1118 int, c1119 int, c1120 int, c1121 int, c1122 int, c1123 int, c1124 int, c1125 int, c1126 int, c1127 int, c1128 int, c1129 int, c1130 int, c1131 int, c1132 int, c1133 int, c1134 int, c1135 int, c1136 int, c1137 int, c1138 int, c1139 int, c1140 int, c1141 int, c1142 int, c1143 int, c1144 int, c1145 int, c1146 int, c1147 int, c1148 int, c1149 int, c1150 int, c1151 int, c1152 int, c1153 int, c1154 int, c1155 int, c1156 int, c1157 int, c1158 int, c1159 int, c1160 int, c1161 int, c1162 int, c1163 int, c1164 int, c1165 int, c1166 int, c1167 int, c1168 int, c1169 int, c1170 int, c1171 int, c1172 int, c1173 int, c1174 int, c1175 int, c1176 int, c1177 int, c1178 int, c1179 int, c1180 int, c1181 int, c1182 int, c1183 int, c1184 int, c1185 int, c1186 int, c1187 int, c1188 int, c1189 int, c1190 int, c1191 int, c1192 int, c1193 int, c1194 int, c1195 int, c1196 int, c1197 int, c1198 int, c1199 int, c1200 int, c1201 int, c1202 int, c1203 int, c1204 int, c1205 int, c1206 int, c1207 int, c1208 int, c1209 int, c1210 int, c1211 int, c1212 int, c1213 int, c1214 int, c1215 int, c1216 int, c1217 int, c1218 int, c1219 int, c1220 int, c1221 int, c1222 int, c1223 int, c1224 int, c1225 int, c1226 int, c1227 int, c1228 int, c1229 int, c1230 int, c1231 int, c1232 int, c1233 int, c1234 int, c1235 int, c1236 int, c1237 int, c1238 int, c1239 int, c1240 int, c1241 int, c1242 int, c1243 int, c1244 int, c1245 int, c1246 int, c1247 int, c1248 int, c1249 int, c1250 int, c1251 int, c1252 int, c1253 int, c1254 int, c1255 int, c1256 int, c1257 int, c1258 int, c1259 int, c1260 int, c1261 int, c1262 int, c1263 int, c1264 int, c1265 int, c1266 int, c1267 int, c1268 int, c1269 int, c1270 int, c1271 int, c1272 int, c1273 int, c1274 int, c1275 int, c1276 int, c1277 int, c1278 int, c1279 int, c1280 int, c1281 int, c1282 int, c1283 int, c1284 int, c1285 int, c1286 int, c1287 int, c1288 int, c1289 int, c1290 int, c1291 int, c1292 int, c1293 int, c1294 int, c1295 int, c1296 int, c1297 int, c1298 int, c1299 int, c1300 int, c1301 int, c1302 int, c1303 int, c1304 int, c1305 int, c1306 int, c1307 int, c1308 int, c1309 int, c1310 int, c1311 int, c1312 int, c1313 int, c1314 int, c1315 int, c1316 int, c1317 int, c1318 int, c1319 int, c1320 int, c1321 int, c1322 int, c1323 int, c1324 int, c1325 int, c1326 int, c1327 int, c1328 int, c1329 int, c1330 int, c1331 int, c1332 int, c1333 int, c1334 int, c1335 int, c1336 int, c1337 int, c1338 int, c1339 int, c1340 int, c1341 int, c1342 int, c1343 int, c1344 int, c1345 int, c1346 int, c1347 int, c1348 int, c1349 int, c1350 int, c1351 int, c1352 int, c1353 int, c1354 int, c1355 int, c1356 int, c1357 int, c1358 int, c1359 int, c1360 int, c1361 int, c1362 int, c1363 int, c1364 int, c1365 int, c1366 int, c1367 int, c1368 int, c1369 int, c1370 int, c1371 int, c1372 int, c1373 int, c1374 int, c1375 int, c1376 int, c1377 int, c1378 int, c1379 int, c1380 int, c1381 int, c1382 int, c1383 int, c1384 int, c1385 int, c1386 int, c1387 int, c1388 int, c1389 int, c1390 int, c1391 int, c1392 int, c1393 int, c1394 int, c1395 int, c1396 int, c1397 int, c1398 int, c1399 int, c1400 int, c1401 int, c1402 int, c1403 int, c1404 int, c1405 int, c1406 int, c1407 int, c1408 int, c1409 int, c1410 int, c1411 int, c1412 int, c1413 int, c1414 int, c1415 int, c1416 int, c1417 int, c1418 int, c1419 int, c1420 int, c1421 int, c1422 int, c1423 int, c1424 int, c1425 int, c1426 int, c1427 int, c1428 int, c1429 int, c1430 int, c1431 int, c1432 int, c1433 int, c1434 int, c1435 int, c1436 int, c1437 int, c1438 int, c1439 int, c1440 int, c1441 int, c1442 int, c1443 int, c1444 int, c1445 int, c1446 int, c1447 int, c1448 int, c1449 int, c1450 int, c1451 int, c1452 int, c1453 int, c1454 int, c1455 int, c1456 int, c1457 int, c1458 int, c1459 int, c1460 int, c1461 int, c1462 int, c1463 int, c1464 int, c1465 int, c1466 int, c1467 int, c1468 int, c1469 int, c1470 int, c1471 int, c1472 int, c1473 int, c1474 int, c1475 int, c1476 int, c1477 int, c1478 int, c1479 int, c1480 int, c1481 int, c1482 int, c1483 int, c1484 int, c1485 int, c1486 int, c1487 int, c1488 int, c1489 int, c1490 int, c1491 int, c1492 int, c1493 int, c1494 int, c1495 int, c1496 int, c1497 int, c1498 int, c1499 int, c1500 int, c1501 int, c1502 int, c1503 int, c1504 int, c1505 int, c1506 int, c1507 int, c1508 int, c1509 int, c1510 int, c1511 int, c1512 int, c1513 int, c1514 int, c1515 int, c1516 int, c1517 int, c1518 int, c1519 int, c1520 int, c1521 int, c1522 int, c1523 int, c1524 int, c1525 int, c1526 int, c1527 int, c1528 int, c1529 int, c1530 int, c1531 int, c1532 int, c1533 int, c1534 int, c1535 int, c1536 int, c1537 int, c1538 int, c1539 int, c1540 int, c1541 int, c1542 int, c1543 int, c1544 int, c1545 int, c1546 int, c1547 int, c1548 int, c1549 int, c1550 int, c1551 int, c1552 int, c1553 int, c1554 int, c1555 int, c1556 int, c1557 int, c1558 int, c1559 int, c1560 int, c1561 int, c1562 int, c1563 int, c1564 int, c1565 int, c1566 int, c1567 int, c1568 int, c1569 int, c1570 int, c1571 int, c1572 int, c1573 int, c1574 int, c1575 int, c1576 int, c1577 int, c1578 int, c1579 int, c1580 int, c1581 int, c1582 int, c1583 int, c1584 int, c1585 int, c1586 int, c1587 int, c1588 int, c1589 int, c1590 int, c1591 int, c1592 int, c1593 int, c1594 int, c1595 int, c1596 int, c1597 int, c1598 int, c1599 int, c1600 int, z nosuch)
--# describe
select 1 from rows from (json_to_record('{}') as (c0 int, c1 int, c2 int, c3 int, c4 int, c5 int, c6 int, c7 int, c8 int, c9 int, c10 int, c11 int, c12 int, c13 int, c14 int, c15 int, c16 int, c17 int, c18 int, c19 int, c20 int, c21 int, c22 int, c23 int, c24 int, c25 int, c26 int, c27 int, c28 int, c29 int, c30 int, c31 int, c32 int, c33 int, c34 int, c35 int, c36 int, c37 int, c38 int, c39 int, c40 int, c41 int, c42 int, c43 int, c44 int, c45 int, c46 int, c47 int, c48 int, c49 int, c50 int, c51 int, c52 int, c53 int, c54 int, c55 int, c56 int, c57 int, c58 int, c59 int, c60 int, c61 int, c62 int, c63 int, c64 int, c65 int, c66 int, c67 int, c68 int, c69 int, c70 int, c71 int, c72 int, c73 int, c74 int, c75 int, c76 int, c77 int, c78 int, c79 int, c80 int, c81 int, c82 int, c83 int, c84 int, c85 int, c86 int, c87 int, c88 int, c89 int, c90 int, c91 int, c92 int, c93 int, c94 int, c95 int, c96 int, c97 int, c98 int, c99 int, c100 int, c101 int, c102 int, c103 int, c104 int, c105 int, c106 int, c107 int, c108 int, c109 int, c110 int, c111 int, c112 int, c113 int, c114 int, c115 int, c116 int, c117 int, c118 int, c119 int, c120 int, c121 int, c122 int, c123 int, c124 int, c125 int, c126 int, c127 int, c128 int, c129 int, c130 int, c131 int, c132 int, c133 int, c134 int, c135 int, c136 int, c137 int, c138 int, c139 int, c140 int, c141 int, c142 int, c143 int, c144 int, c145 int, c146 int, c147 int, c148 int, c149 int, c150 int, c151 int, c152 int, c153 int, c154 int, c155 int, c156 int, c157 int, c158 int, c159 int, c160 int, c161 int, c162 int, c163 int, c164 int, c165 int, c166 int, c167 int, c168 int, c169 int, c170 int, c171 int, c172 int, c173 int, c174 int, c175 int, c176 int, c177 int, c178 int, c179 int, c180 int, c181 int, c182 int, c183 int, c184 int, c185 int, c186 int, c187 int, c188 int, c189 int, c190 int, c191 int, c192 int, c193 int, c194 int, c195 int, c196 int, c197 int, c198 int, c199 int, c200 int, c201 int, c202 int, c203 int, c204 int, c205 int, c206 int, c207 int, c208 int, c209 int, c210 int, c211 int, c212 int, c213 int, c214 int, c215 int, c216 int, c217 int, c218 int, c219 int, c220 int, c221 int, c222 int, c223 int, c224 int, c225 int, c226 int, c227 int, c228 int, c229 int, c230 int, c231 int, c232 int, c233 int, c234 int, c235 int, c236 int, c237 int, c238 int, c239 int, c240 int, c241 int, c242 int, c243 int, c244 int, c245 int, c246 int, c247 int, c248 int, c249 int, c250 int, c251 int, c252 int, c253 int, c254 int, c255 int, c256 int, c257 int, c258 int, c259 int, c260 int, c261 int, c262 int, c263 int, c264 int, c265 int, c266 int, c267 int, c268 int, c269 int, c270 int, c271 int, c272 int, c273 int, c274 int, c275 int, c276 int, c277 int, c278 int, c279 int, c280 int, c281 int, c282 int, c283 int, c284 int, c285 int, c286 int, c287 int, c288 int, c289 int, c290 int, c291 int, c292 int, c293 int, c294 int, c295 int, c296 int, c297 int, c298 int, c299 int, c300 int, c301 int, c302 int, c303 int, c304 int, c305 int, c306 int, c307 int, c308 int, c309 int, c310 int, c311 int, c312 int, c313 int, c314 int, c315 int, c316 int, c317 int, c318 int, c319 int, c320 int, c321 int, c322 int, c323 int, c324 int, c325 int, c326 int, c327 int, c328 int, c329 int, c330 int, c331 int, c332 int, c333 int, c334 int, c335 int, c336 int, c337 int, c338 int, c339 int, c340 int, c341 int, c342 int, c343 int, c344 int, c345 int, c346 int, c347 int, c348 int, c349 int, c350 int, c351 int, c352 int, c353 int, c354 int, c355 int, c356 int, c357 int, c358 int, c359 int, c360 int, c361 int, c362 int, c363 int, c364 int, c365 int, c366 int, c367 int, c368 int, c369 int, c370 int, c371 int, c372 int, c373 int, c374 int, c375 int, c376 int, c377 int, c378 int, c379 int, c380 int, c381 int, c382 int, c383 int, c384 int, c385 int, c386 int, c387 int, c388 int, c389 int, c390 int, c391 int, c392 int, c393 int, c394 int, c395 int, c396 int, c397 int, c398 int, c399 int, c400 int, c401 int, c402 int, c403 int, c404 int, c405 int, c406 int, c407 int, c408 int, c409 int, c410 int, c411 int, c412 int, c413 int, c414 int, c415 int, c416 int, c417 int, c418 int, c419 int, c420 int, c421 int, c422 int, c423 int, c424 int, c425 int, c426 int, c427 int, c428 int, c429 int, c430 int, c431 int, c432 int, c433 int, c434 int, c435 int, c436 int, c437 int, c438 int, c439 int, c440 int, c441 int, c442 int, c443 int, c444 int, c445 int, c446 int, c447 int, c448 int, c449 int, c450 int, c451 int, c452 int, c453 int, c454 int, c455 int, c456 int, c457 int, c458 int, c459 int, c460 int, c461 int, c462 int, c463 int, c464 int, c465 int, c466 int, c467 int, c468 int, c469 int, c470 int, c471 int, c472 int, c473 int, c474 int, c475 int, c476 int, c477 int, c478 int, c479 int, c480 int, c481 int, c482 int, c483 int, c484 int, c485 int, c486 int, c487 int, c488 int, c489 int, c490 int, c491 int, c492 int, c493 int, c494 int, c495 int, c496 int, c497 int, c498 int, c499 int, c500 int, c501 int, c502 int, c503 int, c504 int, c505 int, c506 int, c507 int, c508 int, c509 int, c510 int, c511 int, c512 int, c513 int, c514 int, c515 int, c516 int, c517 int, c518 int, c519 int, c520 int, c521 int, c522 int, c523 int, c524 int, c525 int, c526 int, c527 int, c528 int, c529 int, c530 int, c531 int, c532 int, c533 int, c534 int, c535 int, c536 int, c537 int, c538 int, c539 int, c540 int, c541 int, c542 int, c543 int, c544 int, c545 int, c546 int, c547 int, c548 int, c549 int, c550 int, c551 int, c552 int, c553 int, c554 int, c555 int, c556 int, c557 int, c558 int, c559 int, c560 int, c561 int, c562 int, c563 int, c564 int, c565 int, c566 int, c567 int, c568 int, c569 int, c570 int, c571 int, c572 int, c573 int, c574 int, c575 int, c576 int, c577 int, c578 int, c579 int, c580 int, c581 int, c582 int, c583 int, c584 int, c585 int, c586 int, c587 int, c588 int, c589 int, c590 int, c591 int, c592 int, c593 int, c594 int, c595 int, c596 int, c597 int, c598 int, c599 int, c600 int, c601 int, c602 int, c603 int, c604 int, c605 int, c606 int, c607 int, c608 int, c609 int, c610 int, c611 int, c612 int, c613 int, c614 int, c615 int, c616 int, c617 int, c618 int, c619 int, c620 int, c621 int, c622 int, c623 int, c624 int, c625 int, c626 int, c627 int, c628 int, c629 int, c630 int, c631 int, c632 int, c633 int, c634 int, c635 int, c636 int, c637 int, c638 int, c639 int, c640 int, c641 int, c642 int, c643 int, c644 int, c645 int, c646 int, c647 int, c648 int, c649 int, c650 int, c651 int, c652 int, c653 int, c654 int, c655 int, c656 int, c657 int, c658 int, c659 int, c660 int, c661 int, c662 int, c663 int, c664 int, c665 int, c666 int, c667 int, c668 int, c669 int, c670 int, c671 int, c672 int, c673 int, c674 int, c675 int, c676 int, c677 int, c678 int, c679 int, c680 int, c681 int, c682 int, c683 int, c684 int, c685 int, c686 int, c687 int, c688 int, c689 int, c690 int, c691 int, c692 int, c693 int, c694 int, c695 int, c696 int, c697 int, c698 int, c699 int, c700 int, c701 int, c702 int, c703 int, c704 int, c705 int, c706 int, c707 int, c708 int, c709 int, c710 int, c711 int, c712 int, c713 int, c714 int, c715 int, c716 int, c717 int, c718 int, c719 int, c720 int, c721 int, c722 int, c723 int, c724 int, c725 int, c726 int, c727 int, c728 int, c729 int, c730 int, c731 int, c732 int, c733 int, c734 int, c735 int, c736 int, c737 int, c738 int, c739 int, c740 int, c741 int, c742 int, c743 int, c744 int, c745 int, c746 int, c747 int, c748 int, c749 int, c750 int, c751 int, c752 int, c753 int, c754 int, c755 int, c756 int, c757 int, c758 int, c759 int, c760 int, c761 int, c762 int, c763 int, c764 int, c765 int, c766 int, c767 int, c768 int, c769 int, c770 int, c771 int, c772 int, c773 int, c774 int, c775 int, c776 int, c777 int, c778 int, c779 int, c780 int, c781 int, c782 int, c783 int, c784 int, c785 int, c786 int, c787 int, c788 int, c789 int, c790 int, c791 int, c792 int, c793 int, c794 int, c795 int, c796 int, c797 int, c798 int, c799 int, c800 int, c801 int, c802 int, c803 int, c804 int, c805 int, c806 int, c807 int, c808 int, c809 int, c810 int, c811 int, c812 int, c813 int, c814 int, c815 int, c816 int, c817 int, c818 int, c819 int, c820 int, c821 int, c822 int, c823 int, c824 int, c825 int, c826 int, c827 int, c828 int, c829 int, c830 int, c831 int, c832 int, c833 int, c834 int, c835 int, c836 int, c837 int, c838 int, c839 int, c840 int, c841 int, c842 int, c843 int, c844 int, c845 int, c846 int, c847 int, c848 int, c849 int, c850 int, c851 int, c852 int, c853 int, c854 int, c855 int, c856 int, c857 int, c858 int, c859 int, c860 int, c861 int, c862 int, c863 int, c864 int, c865 int, c866 int, c867 int, c868 int, c869 int, c870 int, c871 int, c872 int, c873 int, c874 int, c875 int, c876 int, c877 int, c878 int, c879 int, c880 int, c881 int, c882 int, c883 int, c884 int, c885 int, c886 int, c887 int, c888 int, c889 int, c890 int, c891 int, c892 int, c893 int, c894 int, c895 int, c896 int, c897 int, c898 int, c899 int, c900 int, c901 int, c902 int, c903 int, c904 int, c905 int, c906 int, c907 int, c908 int, c909 int, c910 int, c911 int, c912 int, c913 int, c914 int, c915 int, c916 int, c917 int, c918 int, c919 int, c920 int, c921 int, c922 int, c923 int, c924 int, c925 int, c926 int, c927 int, c928 int, c929 int, c930 int, c931 int, c932 int, c933 int, c934 int, c935 int, c936 int, c937 int, c938 int, c939 int, c940 int, c941 int, c942 int, c943 int, c944 int, c945 int, c946 int, c947 int, c948 int, c949 int, c950 int, c951 int, c952 int, c953 int, c954 int, c955 int, c956 int, c957 int, c958 int, c959 int, c960 int, c961 int, c962 int, c963 int, c964 int, c965 int, c966 int, c967 int, c968 int, c969 int, c970 int, c971 int, c972 int, c973 int, c974 int, c975 int, c976 int, c977 int, c978 int, c979 int, c980 int, c981 int, c982 int, c983 int, c984 int, c985 int, c986 int, c987 int, c988 int, c989 int, c990 int, c991 int, c992 int, c993 int, c994 int, c995 int, c996 int, c997 int, c998 int, c999 int, c1000 int, c1001 int, c1002 int, c1003 int, c1004 int, c1005 int, c1006 int, c1007 int, c1008 int, c1009 int, c1010 int, c1011 int, c1012 int, c1013 int, c1014 int, c1015 int, c1016 int, c1017 int, c1018 int, c1019 int, c1020 int, c1021 int, c1022 int, c1023 int, c1024 int, c1025 int, c1026 int, c1027 int, c1028 int, c1029 int, c1030 int, c1031 int, c1032 int, c1033 int, c1034 int, c1035 int, c1036 int, c1037 int, c1038 int, c1039 int, c1040 int, c1041 int, c1042 int, c1043 int, c1044 int, c1045 int, c1046 int, c1047 int, c1048 int, c1049 int, c1050 int, c1051 int, c1052 int, c1053 int, c1054 int, c1055 int, c1056 int, c1057 int, c1058 int, c1059 int, c1060 int, c1061 int, c1062 int, c1063 int, c1064 int, c1065 int, c1066 int, c1067 int, c1068 int, c1069 int, c1070 int, c1071 int, c1072 int, c1073 int, c1074 int, c1075 int, c1076 int, c1077 int, c1078 int, c1079 int, c1080 int, c1081 int, c1082 int, c1083 int, c1084 int, c1085 int, c1086 int, c1087 int, c1088 int, c1089 int, c1090 int, c1091 int, c1092 int, c1093 int, c1094 int, c1095 int, c1096 int, c1097 int, c1098 int, c1099 int, c1100 int, c1101 int, c1102 int, c1103 int, c1104 int, c1105 int, c1106 int, c1107 int, c1108 int, c1109 int, c1110 int, c1111 int, c1112 int, c1113 int, c1114 int, c1115 int, c1116 int, c1117 int, c1118 int, c1119 int, c1120 int, c1121 int, c1122 int, c1123 int, c1124 int, c1125 int, c1126 int, c1127 int, c1128 int, c1129 int, c1130 int, c1131 int, c1132 int, c1133 int, c1134 int, c1135 int, c1136 int, c1137 int, c1138 int, c1139 int, c1140 int, c1141 int, c1142 int, c1143 int, c1144 int, c1145 int, c1146 int, c1147 int, c1148 int, c1149 int, c1150 int, c1151 int, c1152 int, c1153 int, c1154 int, c1155 int, c1156 int, c1157 int, c1158 int, c1159 int, c1160 int, c1161 int, c1162 int, c1163 int, c1164 int, c1165 int, c1166 int, c1167 int, c1168 int, c1169 int, c1170 int, c1171 int, c1172 int, c1173 int, c1174 int, c1175 int, c1176 int, c1177 int, c1178 int, c1179 int, c1180 int, c1181 int, c1182 int, c1183 int, c1184 int, c1185 int, c1186 int, c1187 int, c1188 int, c1189 int, c1190 int, c1191 int, c1192 int, c1193 int, c1194 int, c1195 int, c1196 int, c1197 int, c1198 int, c1199 int, c1200 int, c1201 int, c1202 int, c1203 int, c1204 int, c1205 int, c1206 int, c1207 int, c1208 int, c1209 int, c1210 int, c1211 int, c1212 int, c1213 int, c1214 int, c1215 int, c1216 int, c1217 int, c1218 int, c1219 int, c1220 int, c1221 int, c1222 int, c1223 int, c1224 int, c1225 int, c1226 int, c1227 int, c1228 int, c1229 int, c1230 int, c1231 int, c1232 int, c1233 int, c1234 int, c1235 int, c1236 int, c1237 int, c1238 int, c1239 int, c1240 int, c1241 int, c1242 int, c1243 int, c1244 int, c1245 int, c1246 int, c1247 int, c1248 int, c1249 int, c1250 int, c1251 int, c1252 int, c1253 int, c1254 int, c1255 int, c1256 int, c1257 int, c1258 int, c1259 int, c1260 int, c1261 int, c1262 int, c1263 int, c1264 int, c1265 int, c1266 int, c1267 int, c1268 int, c1269 int, c1270 int, c1271 int, c1272 int, c1273 int, c1274 int, c1275 int, c1276 int, c1277 int, c1278 int, c1279 int, c1280 int, c1281 int, c1282 int, c1283 int, c1284 int, c1285 int, c1286 int, c1287 int, c1288 int, c1289 int, c1290 int, c1291 int, c1292 int, c1293 int, c1294 int, c1295 int, c1296 int, c1297 int, c1298 int, c1299 int, c1300 int, c1301 int, c1302 int, c1303 int, c1304 int, c1305 int, c1306 int, c1307 int, c1308 int, c1309 int, c1310 int, c1311 int, c1312 int, c1313 int, c1314 int, c1315 int, c1316 int, c1317 int, c1318 int, c1319 int, c1320 int, c1321 int, c1322 int, c1323 int, c1324 int, c1325 int, c1326 int, c1327 int, c1328 int, c1329 int, c1330 int, c1331 int, c1332 int, c1333 int, c1334 int, c1335 int, c1336 int, c1337 int, c1338 int, c1339 int, c1340 int, c1341 int, c1342 int, c1343 int, c1344 int, c1345 int, c1346 int, c1347 int, c1348 int, c1349 int, c1350 int, c1351 int, c1352 int, c1353 int, c1354 int, c1355 int, c1356 int, c1357 int, c1358 int, c1359 int, c1360 int, c1361 int, c1362 int, c1363 int, c1364 int, c1365 int, c1366 int, c1367 int, c1368 int, c1369 int, c1370 int, c1371 int, c1372 int, c1373 int, c1374 int, c1375 int, c1376 int, c1377 int, c1378 int, c1379 int, c1380 int, c1381 int, c1382 int, c1383 int, c1384 int, c1385 int, c1386 int, c1387 int, c1388 int, c1389 int, c1390 int, c1391 int, c1392 int, c1393 int, c1394 int, c1395 int, c1396 int, c1397 int, c1398 int, c1399 int, c1400 int, c1401 int, c1402 int, c1403 int, c1404 int, c1405 int, c1406 int, c1407 int, c1408 int, c1409 int, c1410 int, c1411 int, c1412 int, c1413 int, c1414 int, c1415 int, c1416 int, c1417 int, c1418 int, c1419 int, c1420 int, c1421 int, c1422 int, c1423 int, c1424 int, c1425 int, c1426 int, c1427 int, c1428 int, c1429 int, c1430 int, c1431 int, c1432 int, c1433 int, c1434 int, c1435 int, c1436 int, c1437 int, c1438 int, c1439 int, c1440 int, c1441 int, c1442 int, c1443 int, c1444 int, c1445 int, c1446 int, c1447 int, c1448 int, c1449 int, c1450 int, c1451 int, c1452 int, c1453 int, c1454 int, c1455 int, c1456 int, c1457 int, c1458 int, c1459 int, c1460 int, c1461 int, c1462 int, c1463 int, c1464 int, c1465 int, c1466 int, c1467 int, c1468 int, c1469 int, c1470 int, c1471 int, c1472 int, c1473 int, c1474 int, c1475 int, c1476 int, c1477 int, c1478 int, c1479 int, c1480 int, c1481 int, c1482 int, c1483 int, c1484 int, c1485 int, c1486 int, c1487 int, c1488 int, c1489 int, c1490 int, c1491 int, c1492 int, c1493 int, c1494 int, c1495 int, c1496 int, c1497 int, c1498 int, c1499 int, c1500 int, c1501 int, c1502 int, c1503 int, c1504 int, c1505 int, c1506 int, c1507 int, c1508 int, c1509 int, c1510 int, c1511 int, c1512 int, c1513 int, c1514 int, c1515 int, c1516 int, c1517 int, c1518 int, c1519 int, c1520 int, c1521 int, c1522 int, c1523 int, c1524 int, c1525 int, c1526 int, c1527 int, c1528 int, c1529 int, c1530 int, c1531 int, c1532 int, c1533 int, c1534 int, c1535 int, c1536 int, c1537 int, c1538 int, c1539 int, c1540 int, c1541 int, c1542 int, c1543 int, c1544 int, c1545 int, c1546 int, c1547 int, c1548 int, c1549 int, c1550 int, c1551 int, c1552 int, c1553 int, c1554 int, c1555 int, c1556 int, c1557 int, c1558 int, c1559 int, c1560 int, c1561 int, c1562 int, c1563 int, c1564 int, c1565 int, c1566 int, c1567 int, c1568 int, c1569 int, c1570 int, c1571 int, c1572 int, c1573 int, c1574 int, c1575 int, c1576 int, c1577 int, c1578 int, c1579 int, c1580 int, c1581 int, c1582 int, c1583 int, c1584 int, c1585 int, c1586 int, c1587 int, c1588 int, c1589 int, c1590 int, c1591 int, c1592 int, c1593 int, c1594 int, c1595 int, c1596 int, c1597 int, c1598 int, c1599 int), json_to_record('{}') as (d0 int, d1 int, d2 int, d3 int, d4 int, d5 int, d6 int, d7 int, d8 int, d9 int, d10 int, d11 int, d12 int, d13 int, d14 int, d15 int, d16 int, d17 int, d18 int, d19 int, d20 int, d21 int, d22 int, d23 int, d24 int, d25 int, d26 int, d27 int, d28 int, d29 int, d30 int, d31 int, d32 int, d33 int, d34 int, d35 int, d36 int, d37 int, d38 int, d39 int, d40 int, d41 int, d42 int, d43 int, d44 int, d45 int, d46 int, d47 int, d48 int, d49 int, d50 int, d51 int, d52 int, d53 int, d54 int, d55 int, d56 int, d57 int, d58 int, d59 int, d60 int, d61 int, d62 int, d63 int, d64 int)) x
--# describe
insert into w values (1, 'x'), (2)
--# describe
insert into w (a, b) values (1, 'x'), (2)
--# describe
insert into w (a, b) values (1, 'x'), (2, 'y', 3)
--# describe
insert into w values (1), (2, 'y')
--# describe
insert into w (a, b) values (1, 'x'), (default)
--# describe
insert into w (a) values (1, 2), (3)
--# describe
insert into w (a, b) values (1), (2, 'y')
--# describe
insert into w (a, b) values (true, 'x'), (2)
--# describe
insert into w (a, b) values (true, 'x'), (nope, 'y')
--# describe
insert into w (a, b) values (1, 'x'), (nope)
--# describe
insert into w (a) values (1, nope)
--# describe
insert into w values (1, 'x'), (default, default), (2, 'z')
--# error
select a from t union select b from t
--# error
select b from t union select a from t
--# error
select a, b from t union select x from u
--# error
select a from t intersect select x, y from u
--# error
select a from t except all select x, y from u
--# error
select a from t union select from u
--# error
select from t union select a from u
--# error
select a from t union select x from u order by b
--# error
select a from t union select x from u order by x
--# error
select a from t union select x from u order by a + 1
--# error
select a from t union select x from u order by upper(a)
--# error
select a from t union select x from u order by -a
--# error
select a from t union select x from u order by a, a + 1
--# error
select a from t union select x from u order by t.a
--# error
select a from t union select x from u order by 2
--# error
select a from t union select x from u order by nope
--# error
select a, a from t union select x, x from u order by a
--# error
select a from t union select x from u order by count(*)
--# error
select a from t union select x from u for update
--# error
select a from t for update union select x from u
--# error
(select a from t for update) union select x from u
--# error
select a from t union (select x from u for share)
--# error
(select a from t for no key update) except select x from u
--# error
select a from t intersect (select x from u for key share)
--# error
select a from t union select 'x'
--# error
select 'x' union select a from t
--# error
select 1 union select 'abc' union select 2
--# error
select a from t union select nope from u
--# error
select nope from t union select x from u
--# error
select a from t union select x from nope
--# error
select a from t union select x from u limit a
--# error
select a from t union select x from u limit x
--# error
select d from t union select a from t
--# error
select true union select 1.5
--# error
select '{}'::json union select '{}'::json
--# error
select 1, '{}'::json union select 1, '{}'::json
--# error
select '{}'::json intersect select '{}'::json
--# error
select '{}'::json except all select null
--# error
select * from t union select * from u
--# error
select t.* from t union select x, y, z from u
--# error
select a from t, (select t.a union select 1) s
--# error
select a from t where a in (select x, y from u union select 1, 'b')
--# error
select a from t where a = (select x, y from u union select 1, 'b')
--# error
select a from t union select sum(x) from u where sum(x) > 1
--# error
select a, c from t union select b, c from t
--# error
insert into w (a) select 1, 2 union select 3, 4
--# error
insert into w (a, b, c) select 1, 'a' union select 3, 'b'
--# error
insert into w (a) select b from t union select y from u
--# error
insert into w (a) select b || 'x' from t union select y from u
--# error
insert into w (a) select 'x' union select 'y'
--# error
select array[1] union select 1
--# error
select a from t union select * from u
--# error
select z from (select 1 a union select 2) s
--# error
select a from t union select max(x), 1 from u
--# error
select a from t union select x into nope from u
--# error
select * from (select a into nope from t union select x from u) s
--# describe
with x as (select 1), x as (select 2) select * from x
--# describe
with recursive x as (select 1), y as (select 1), x as (select 2) select * from x
--# describe
with x(a, b) as (select 1) select * from x
--# describe
with recursive x(a, b) as (select 1 union all select a from x) select * from x
--# describe
with x as (select * from y), y as (select 1) select * from x
--# describe
with x as (select * from x) select * from x
--# describe
with x as (select 1) select * from public.x
--# describe
with x as (select 1 as a) select b from x
--# describe
with x as (select 1 as a) select x.b from x
--# describe
with x as (select 1 as a) select t.a from x
--# describe
with x(a) as (select 1) select * from x as z(b, c)
--# describe
with x as (select 1 as a) select * from x, x
--# describe
with x as (select a from nope) select 1
--# describe
with x as (select nope from t) select 1
--# describe
with x as (select 1 as a) insert into x values (1)
--# describe
with x as (select 1 as a) delete from x
--# describe
with x as (select 1 as a) update x set a = 2
--# describe
with x as (select t.a) select * from t, x
--# describe
with recursive x(n) as (select n from x) select * from x
--# describe
with recursive x(n) as (select 1 union all select n from x union all select n from x) select * from x
--# describe
with recursive x(n) as (select 1 union all select a.n from x a, x b) select * from x
--# describe
with recursive x(n) as (select n from x union all select 1) select * from x
--# describe
with recursive x(n) as (select 1 intersect select n + 1 from x) select * from x
--# describe
with recursive x(n) as (select 1 intersect all select n + 1 from x) select * from x
--# describe
with recursive x(n) as (select 1 except select n + 1 from x) select * from x
--# describe
with recursive x(n) as (select 1 except all select n + 1 from x) select * from x
--# describe
with recursive x(n) as (select 1 union all (select n from x except select 1)) select * from x
--# describe
with recursive x(n) as (select 1 union all (select 1 except select n from x)) select * from x
--# describe
with recursive x(n) as (select 1 union all (select n from x intersect all select 1)) select * from x
--# describe
with recursive x(n) as (select 1 union all select 1 from t left join x on true) select * from x
--# describe
with recursive x(n) as (select 1 union all select 1 from x right join t on true) select * from x
--# describe
with recursive x(n) as (select 1 union all select 1 from x full join t on x.n = t.a) select * from x
--# describe
with recursive x(n) as (select 1 union all select 1 where exists (select 1 from x)) select * from x
--# describe
with recursive x(n) as (select 1 union all select (select n from x)) select * from x
--# describe
with recursive x(n) as (select 1 union all select 1 from t where a in (select n from x)) select * from x
--# describe
with recursive x(n) as (select 1 union all select n + 1 from x order by 1) select * from x
--# describe
with recursive x(n) as (select 1 union all select n + 1 from x limit 10) select * from x
--# describe
with recursive x(n) as (select 1 union all select n + 1 from x offset 1) select * from x
--# describe
with recursive x(n) as (select 1 union all select n + 1 from x for update) select * from x
--# describe
with recursive x(n) as (select 1 union all select sum(n) from x) select * from x
--# describe
with recursive x(n) as (select 1 union all select count(*) from x) select * from x
--# describe
with recursive x(n) as (select 1 union all select n + 1.5 from x) select * from x
--# describe
with recursive x(n) as (select 1 union all select n || 'a' from x) select * from x
--# describe
with recursive x(n) as (select 'a' union all select n || 'a' from x) select 1 / 0
--# describe
with recursive x(n) as (select 'a'::varchar(5) union all select n || 'a' from x) select * from x
--# describe
with recursive x(n) as (select 1::numeric(5, 2) union all select n + 1 from x) select * from x
--# describe
with recursive x(n) as (select null union all select n + 1 from x) select * from x
--# describe
with recursive x(n) as (select 1 union all select n, 2 from x) select * from x
--# describe
with recursive x(n) as (select 1, 2 union all select n from x) select * from x
--# describe
with recursive x as (select 1 from y), y as (select 1 from x) select * from x
--# describe
with recursive x as (select 1 from y), y as (select 1 from z), z as (select 1 from x) select * from x
--# describe
with recursive x(n) as (select 1 union all select n + 1 from x having true) select * from x limit 1
--# describe
with recursive x(n) as (with y as (select n from x) select 1 union all select n from y) select * from x
--# describe
with recursive x(j) as (select '1'::json union select j from x) select * from x
--# describe
with recursive x(n) as (select 1 union all select n + 1 from x where m < 3) select * from x
--# describe
with recursive x(n) as (select 1 union all select n + 1 from x where sum(n) > 3) select * from x
--# describe
with recursive x(n) as (select 1 union all select z.n from x) select * from x
--# describe
with recursive x(n) as (select 1 union all select y.n from x y where x.n = 1) select * from x
--# describe
with recursive x as (select 1 union all select 1 from (select * from x) s, (select * from x) r) select * from x
--# describe
with recursive x as (select 1 union all select 1 from x join (select 1 from x) s on true) select * from x
--# describe
with x as (select 1 into y) select * from x
--# describe
with recursive x as (select 1 into y union all select 1 from x) select * from x
--# describe
select * from (with x as (select 1 as a) select a from x) s where x.a = 1
--# describe
select (with x as (select 1 as a, 2 as b) select * from x)
--# describe
select x.a from t, (with x as (select 1 as a) select a from x) s
--# describe
with x as (select 1 as a) select 1 union select a, a from x
--# describe
with x as (select 1 as a) select 1 union select 'z' from x
--# describe
with x as (select 1/0 as a) select a from x
--# describe
with x as materialized (select 1/0 as a) select a from x
--# describe
with x as (select 1/0 as a) select 1 from x, x y
--# describe
with x as (select a from t for update) select * from x
--# describe
with x as (values (1, 2), (3)) select * from x
--# describe
with x as (select 1 as a) select x.xmin from x
--# describe
select s.ctid from (select a from t) s
--# error
select 'a'::tsvector @@ 1
--# error
select 'a'::tsvector + 'b'::tsvector
--# error
select a::tsvector from t
--# error
select 'a'::tsvector::int4
--# error
select 'a'::tsvector::tsquery
--# error
select sum('a'::tsvector)
--# error
select setweight('a'::tsvector)
--# error
select to_tsquery(a) from t
--# error
select 'a'::tsvector like 'a'
--# error
select 'a'::tsvector(3)
--# error
select ts_headline(1, 'x')
--# error
select ts_rewrite('a'::tsquery, 1, 2)
--# error
select ts_lexize('english_stem')
--# error
select * from ts_parse('default')
--# error
select * from ts_token_type()
--# error
select * from ts_debug('english', 'a', 'b')
--# error
select * from ts_parse('default', 'a') as p(a, b, c)
--# error
select nope from ts_debug('a')
--# error
select * from unnest('a'::tsquery)
--# describe
select row_number() over w from t
--# describe
select row_number() over (w) from t
--# describe
select row_number() over (w order by a) from t window v as ()
--# describe
select 1 from t window w as (order by a), w as (order by b)
--# describe
select 1 from t window w as (v), v as (order by b)
--# describe
select sum(a) over (w partition by b) from t window w as ()
--# describe
select sum(a) over (w order by b) from t window w as (order by a)
--# describe
select sum(a) over (w) from t window w as (order by a rows 1 preceding)
--# describe
select sum(a) over (w order by b) from t window w as (rows 1 preceding)
--# describe
select sum(a) over (w rows 2 preceding) from t window w as (rows 1 preceding)
--# describe
select sum(a) over w from t window w as (order by a rows 1 preceding)
--# describe
select 1 from t window w as (range 1 preceding)
--# describe
select sum(a) over (order by a, b range 1 preceding) from t
--# describe
select sum(a) over (order by a, a desc range 1 preceding) from t
--# describe
select sum(a) over (range between unbounded preceding and 1 following) from t
--# describe
select sum(a) over (groups 1 preceding) from t
--# describe
select sum(a) over (groups unbounded preceding) from t
--# describe
select sum(a) over (order by c range 1 preceding) from t
--# describe
select sum(a) over (order by f range 1 preceding) from t
--# describe
select sum(k) over (order by v range 1 preceding) from s
--# describe
select sum(a) over (order by a range '1 day'::interval preceding) from t
--# describe
select sum(a) over (order by g range 1 preceding) from t
--# describe
select sum(a) over (order by h range 1.5 preceding) from t
--# describe
select sum(a) over (order by a range 'x' preceding) from t
--# describe
select sum(a) over (order by g range 'x' preceding) from t
--# describe
select sum(a) over (order by d range 1.5::float8 preceding) from t
--# describe
select sum(a) over (order by a rows a preceding) from t
--# describe
select sum(a) over (order by a rows between 1 preceding and a + 1 following) from t
--# describe
select sum(a) over (order by a range b preceding) from t
--# describe
select sum(a) over (order by a groups b preceding) from t
--# describe
select sum(a) over (order by a rows 'x' preceding) from t
--# describe
select sum(a) over (order by a rows 1.5 preceding) from t
--# describe
select sum(a) over (order by a rows true preceding) from t
--# describe
select sum(a) over (order by a rows sum(1) preceding) from t
--# describe
select sum(a) over (order by a range count(*) preceding) from t
--# describe
select sum(a) over (order by a groups max(1) preceding) from t
--# describe
select sum(a) over (order by a rows row_number() over () preceding) from t
--# describe
select sum(a) over (order by row_number() over ()) from t
--# describe
select sum(a) over (partition by rank() over ()) from t
--# describe
select sum(a) over (order by a rows generate_series(1, 2) preceding) from t
--# describe
select sum(row_number() over ()) from t
--# describe
select sum(a) filter (where row_number() over () > 1) from t
--# describe
select sum(a) filter (where row_number() over () > 1) over () from t
--# describe
select sum(generate_series(1, a)) over () from t
--# describe
select row_number() from t
--# describe
select row_number() over (order by nope) from t
--# describe
select row_number() over (order by 1), row_number() over (order by foo) from (select 1 as x) foo
--# describe
select a as z, row_number() over (order by z) from t
--# describe
select b, rank() over (order by a) from t group by b
--# describe
select b, rank() over (partition by b order by a) from t group by b
--# describe
select b, rank() over w from t group by b window w as (partition by c)
--# describe
select b, sum(a) filter (where a > 1) over () from t group by b
--# describe
select b, rank() over (order by b) from t group by b window w as (order by a)
--# describe
select a from t join u on row_number() over () = 1
--# describe
select 1 limit row_number() over ()
--# describe
insert into t (a) values (row_number() over ())
--# describe
update t set b = row_number() over ()
--# describe
delete from t where rank() over () = 1
--# describe
select a from t group by rank() over ()
--# describe
select distinct a from t order by rank() over (order by b)
--# describe
select ntile(1.5) over () from t
--# describe
select ntile('x') over () from t
--# describe
select nth_value(a, 1::int8) over () from t
--# describe
select lag(a, 1::int8) over () from t
--# describe
select first_value('a') over ()
--# describe
select row_number(1) over () from t
--# describe
select nope() over () from t
--# describe
select nope(a) over (partition by nope) from t
--# describe
select lag(a, 1, true) over () from t
--# describe
select variance(a order by a) over () from t
--# describe
select percentile_cont(0.5) within group (order by e) over () from t
--# describe
select count(distinct a) over () from t
--# describe
select a from t for update of nope
--# describe
select max(a) over (order by j) from (select '{}'::json as j, 1 as a) q
--# describe
select max(a) over (partition by j) from (select '{}'::json as j, 1 as a) q
--# describe
with recursive r as (select 1 as n union all select sum(n) over () from r) select * from r
--# describe
update t set b = 1 from t
--# describe
update t set b = 1 from u t
--# describe
update t set b = 1 from u, u
--# describe
update t q set b = 1 from u where t.a = 1
--# describe
update t set b = 1 from (select t.a) x
--# describe
update t set b = 1 from generate_series(1, t.a) g
--# describe
update t set b = 1 from u join v on v.a = t.a
--# describe
update t set x = 1 from u
--# describe
update t set b = x.nope from u x
--# describe
update t set b = z from u, (select 1 as z) w
--# describe
update t set b = y from u
--# describe
update t set b = count(u.x) from u
--# describe
update t set b = 1 from u where t.a = max(u.x)
--# describe
update t set b = 1 from u where u.x
--# describe
update t set b = 1 from nowhere
--# describe
update t set b = $1 from u where t.a = u.x and u.y = $2
--# describe
delete from t using t
--# describe
delete from t using u t
--# describe
delete from t using u where a = z and nope = 1
--# describe
delete from t q using u where t.a = 1
--# describe
delete from t using generate_series(1, t.a) g
--# describe
delete from t using (select t.a) x
--# describe
delete from t using u returning q.x
--# describe
delete from t using lateral (select 1) x
--# describe
update t set a = 1 from u returning nope.*
--# describe
delete from t q using u returning t.*
--# describe
update t set nope = 1 where none = 2
--# describe
update t set b = nope where none = 2
--# describe
update t set b = nope returning none
--# describe
update t set b = 1 where none = 2 returning nope
--# describe
update t set b = nope from nowhere where none = 2
--# describe
update t set b = $1 where a = $2 returning $1 || 'x'
--# describe
insert into u values (1) on conflict do update set z = 1
--# describe
insert into u values (1) on conflict (nope) do nothing
--# describe
insert into u values (1) on conflict (x desc) do nothing
--# describe
insert into u values (1) on conflict (x nulls first) do nothing
--# describe
insert into u values (1) on conflict (excluded.x) do nothing
--# describe
insert into u values (1) on conflict ((excluded.x)) do nothing
--# describe
insert into u values (1) on conflict ((count(*))) do nothing
--# describe
insert into u values (1) on conflict ((count(*) over ())) do nothing
--# describe
insert into u values (1) on conflict (((select 1))) do nothing
--# describe
insert into u values (1) on conflict ((generate_series(1, 2))) do nothing
--# describe
insert into u values (1) on conflict (x) where count(*) > 1 do nothing
--# describe
insert into u values (1) on conflict (x) where (select true) do nothing
--# describe
insert into u values (1) on conflict (x) where nope do nothing
--# describe
insert into u values (1) on conflict on constraint nope do nothing
--# describe
insert into u values (1) on conflict on constraint nope do update set z = 1 returning q
--# describe
insert into u values (1) on conflict (x, y) do update set z = z + 1
--# describe
insert into u values (1) on conflict (x, y) do update set nope = 1
--# describe
insert into u values (1) on conflict (x, y) do update set z = nope
--# describe
insert into u values (1) on conflict (x, y) do update set z = excluded.nope
--# describe
insert into u values (1) on conflict (x, y) do update set z = 'a'
--# describe
insert into u values (1) on conflict (x, y) do update set z = excluded.y
--# describe
insert into u values (1) on conflict (x, y) do update set z = 1, z = 2
--# describe
insert into u values (1) on conflict (x, y) do update set excluded.z = 1
--# describe
insert into u values (1) on conflict (x, y) do update set u.z = 1
--# describe
insert into u values (1) on conflict (x, y) do update set z = 1 where z > 1
--# describe
insert into u values (1) on conflict (x, y) do update set z = 1 where u.x
--# describe
insert into u values (1) on conflict (x, y) do update set z = 1 where count(*) > 1
--# describe
insert into u values (1) on conflict (x, y) do update set z = count(*)
--# describe
insert into u values (1) on conflict (x, y) do update set z = generate_series(1, 2)
--# describe
insert into u values (1) on conflict (x, y) do update set z = 1 returning excluded.z
--# describe
insert into u select a from t on conflict (x, y) do update set z = t.a
--# describe
insert into u select a from t on conflict (x, y) do update set z = t.a where nope
--# describe
insert into u as q values (1) on conflict (x, y) do update set z = u.z
--# describe
insert into u as excluded values (1) on conflict (x, y) do update set z = excluded.z
--# describe
insert into u values (nope) on conflict (nope) do nothing
--# describe
insert into u values (1) on conflict (x) do nothing returning nope
--# error
select distinct on (a, c) a, b, c from t order by a, b, c
--# error
select distinct on (c, b, a) a from t order by a, d, b, c
--# error
select distinct on (c, a, d) a from t order by a, b, c
--# error
select distinct on (b) a from t order by a, b
--# describe
select distinct a from t for update
--# describe
select distinct a from t for no key update
--# describe
select a, count(*) from t group by a for update
--# describe
select a from t group by a having a > 1 for share
--# describe
select 1 from t having true for share
--# describe
select 1 from t having count(*) > 0 for share
--# describe
select count(*) from t for key share
--# describe
select sum(a) from t for update of t
--# describe
select row_number() over () from t for update
--# describe
select generate_series(1, a) from t for update
--# describe
select a from t order by generate_series(1, a) for update
--# describe
select a from t for update of s2.t
--# describe
select a from t for update of public.t
--# describe
select * from t join v on t.a = v.a for update of nope, t
--# describe
select * from t j1 join v on j1.a = v.a for update of t
--# describe
select * from t j1 join v on j1.a = v.a for update of j1, v
--# describe
select * from (t join v on t.a = v.a) as j for update of j
--# describe
select * from (t join v on t.a = v.a) as j for update of t
--# describe
select * from (t join v on t.a = v.a) as j for update
--# describe
select * from t join v using (a) for update of t, v
--# describe
select * from generate_series(1, 2) g for update
--# describe
select * from generate_series(1, 2) g for update of g
--# describe
select * from t, generate_series(1, 2) g for update
--# describe
select * from t, generate_series(1, 2) g for update of g
--# describe
select * from (values (1)) x(a) for update
--# describe
select * from (values (1)) x(a) for update of x
--# describe
select * from t, (values (1)) x(q) for update of x
--# describe
select * from t, (values (1)) x(q) for update
--# describe
values (1) for update
--# describe
values (1) for share of t
--# describe
with x as (select 1 as q) select * from x for update
--# describe
with x as (select 1 as q) select * from x for update of x
--# describe
with x as (select 1 as q) select * from x, t for update
--# describe
with x as (select 1 as q) select * from x, t for update of t
--# describe
with t as (select 1 as q) select * from t for update of t
--# describe
select * from t left join v on t.a = v.a for update
--# describe
select * from t left join v on t.a = v.a for update of v
--# describe
select * from t left join v on t.a = v.a for update of t
--# describe
select * from t right join v on t.a = v.a for update of t
--# describe
select * from t right join v on t.a = v.a for update of v
--# describe
select * from t full join v on t.a = v.a for update of v
--# describe
select * from t full join v on t.a = v.a for update of t
--# describe
select * from t full join v on t.a = v.a for update
--# describe
select * from t left join v on t.a = v.a where v.a > 1 for update of v
--# describe
select * from t left join v on t.a = v.a where v.id is null for update of v
--# describe
select * from t left join (select * from v) x on t.a = x.a for update of x
--# describe
select * from t left join (select v.* from v join w on true) x on t.a = x.a for update
--# describe
select * from (select distinct a from t) x for update
--# describe
select * from (select a from t group by a) x for update
--# describe
select * from (select count(*) from t) x for update
--# describe
select * from (select a from t union select a from v) x for update
--# describe
select * from (select a from t union all select a from v) x for update of x
--# describe
select * from (select a, row_number() over () from t) x for update
--# describe
select * from (select generate_series(1, a) from t) x for update
--# describe
select * from (select a from t limit 1) x for update
--# describe
select * from (select a from t offset 1) x for update of x
--# describe
select * from (select a from t order by b) x for update of x
--# describe
select * from (select a from t for share) x for update
--# describe
select * from (select a from (select distinct a from t) y) x for update
--# describe
select * from (select * from generate_series(1, 2)) x for update
--# describe
select * from (with y as (select 1 as q) select * from y) x for update
--# describe
select * from (select 1 as q) x for update
--# describe
select * from (values (1), (2)) x for update of nope
--# describe
select a from t union all select a from v for update
--# describe
select a from t intersect select a from v for share
--# describe
select a from t except (select a from v for share)
--# describe
(select a from t for update) except select a from v
--# describe
(select a from t order by a limit 1 for update) union all select a from v
--# describe
select * from t where a in (select a from v for update)
--# describe
select * from t where a in (select a from v union select 1 for update)
--# describe
select * from t where exists (select 1 from v where v.a = t.a for update)
--# describe
select (select a from v limit 1 for update) from t
--# describe
select (select count(*) from v for update) from t
--# describe
select 1 for update
--# describe
select 1 for update of t
--# describe
select a from t for update for share
--# describe
select a from t for update of t for share of nope
--# describe
select a from t for update of t, t
--# describe
select a from t for update nowait
--# describe
select a from t for share skip locked
--# describe
select a from t for update of t nowait for share of t skip locked
--# describe
insert into u (x, y) select a, b from t for update
--# describe
insert into u (x, y) values (1, 'a') for update
--# describe
insert into u (x, y) select count(*), 'a' from t for update
--# describe
update t set b = 'x' where a in (select a from v for update skip locked limit 1)
--# describe
delete from t where a = (select a from v order by id limit 1 for no key update nowait)
--# describe
with x as (select a from t for update) select * from x, t for share
--# describe
with recursive x(n) as (select a from t for update union all select n + 1 from x) select * from x
--# describe
with recursive x(n) as (select a from t union all select n + 1 from x join t on true for update of t) select * from x
--# describe
with recursive x(n) as (select a from t union all (select n + 1 from x limit 1)) select * from x for update
--# describe
select a from t limit $1 for update
--# describe
select a from t where b = $1 for update of t limit $2
--# describe
select a from t fetch first 2 rows with ties for update
--# describe
select a from t order by a fetch first 2 rows with ties for update
--# describe
select a from t order by a fetch first 2 rows with ties for update skip locked
--# describe
select a from t for update order by a
--# describe
select a from t for update limit 1
--# describe
select distinct on (a) a from t for update
--# describe
select nope from t for update
--# describe
select count(*) filter (where true) from t for update
--# describe
select a from t group by () for update
--# describe
select a from t for update of
--# describe
select a from t for updat
--# describe
select * from v as t for update of v
--# describe
select * from pg_class for update
--# describe
select * from "Mixed" for update of mixed
--# describe
select * from "Mixed" for update of "Mixed"
--# describe
select * from (select t.a, v.id from t left join v on v.a = t.a order by t.a limit 5) x for update
--# describe
select * from (select t.a, v.id from t left join v on v.a = t.a order by t.a) x for update
--# describe
select * from (select t.a, v.id from t left join v on v.a = t.a for update of t) x for update
--# describe
select * from t left join (select 1 as q limit 1) x on true for share
--# describe
select * from (select a from t) for update of unnamed_subquery
--# describe
with recursive r(a) as (select b'1' union select a || b'1' from r) select a from r
--# describe
with recursive r(a) as (select '1'::money union select a * 2 from r) select a from r
--# describe
with recursive r(a) as (select array['1'::money] union select a from r) select a from r
--# describe
with recursive r(n) as (select 1 union all select n + coalesce((select max(n) from r), 0) from r where n < 3) select * from r
--# describe
with recursive r(n) as (select 1 union all select n + greatest((select n from r), 0) from r where n < 3) select * from r
--# describe
with recursive r(n) as (select 1 union all select n + 1 from r where (select n from r) is null) select * from r
--# describe
with recursive r(n) as (select 1 union all select n + 1 from r where (select n > 1 from r) is true) select * from r
--# describe
with recursive r(n) as (select 1 union all select (array[1, 2])[(select n from r)] from r) select * from r
--# describe
with recursive r(n) as (select 1 union all select (array[1, 2])[(select n from r):2][1] from r) select * from r
--# describe
with recursive r(n) as (select 1 union all select (array[1, 2])[1:(select n from r)] from r) select * from r
--# describe
with recursive r(n) as (select 1 union all select (array[(select n from r)])[1] from r) select * from r
--# describe
with recursive r(n) as (select 'a'::text union all select (select n from r) collate "C" from r) select * from r
--# describe
with recursive r(n) as (select 1 union all select extract(day from make_interval(days => (select n from r)))::int from r) select * from r
--# describe
with recursive r(n) as (select 1 union all select (sum(n) over w)::int from r window w as (order by (select n from r))) select * from r
--# describe
with recursive r(n) as (select 1 union all select n from r group by grouping sets ((n), ((select n from r)))) select * from r
--# describe
with recursive r(n) as (select 1 union all select grouping((select n from r)) from r group by n) select * from r
--# describe
with recursive r(n) as (select 1 union all select n from u tablesample system ((select n from r))) select * from r
--# describe
with recursive r(n) as (select 1 union all select x from u tablesample system (1) repeatable ((select n from r))) select * from r
--# describe
with recursive w as (update t set (a, i) = (select 1, 2 from v2) returning a), v2 as (select 1 q) select * from w
--# describe
select sum(a) within group (order by a) over () from t
--# describe
select row_number() within group (order by a) over () from t
--# describe
select lag(a) within group (order by a) over () from t
--# describe
select * from (values (1)) v(x) union select * from (values (true)) w(x)
--# describe
select *, 1 from (values (1)) v(x) union select 1, true
--# describe
insert into u values (1) on conflict on constraint u_x_y_key do nothing
--# describe
select string_agg(b) within group (order by b) over () from t
--# describe
with recursive r(n) as (select 1 union all (select n from r intersect all select 1)) select * from r
--# describe
with recursive r(n) as (select 1 union all (select 1 intersect all select n from r)) select * from r
--# describe
with recursive r(n) as (select 1 union all (select n from r except all select 1)) select * from r
--# describe
with recursive r(n) as (select 1 union all (select n from r except select 1)) select * from r
--# describe
with recursive r(n) as (select 1 union all (select 2 except select n from r)) select * from r
--# describe
with recursive r(n) as (select 1 union all (select 2 except select n from r order by (select n from r))) select * from r
--# describe
with recursive r(n) as (select 1 union all (select n from r intersect select 1 order by (select n from r))) select * from r
--# describe
with recursive r(n) as (select 1 union all (select n from r union all select 1 order by (select n from r))) select * from r
--# describe
with recursive r(n) as (select 1 union all select n + 1 from r order by 1 + n) select * from r
--# describe
with recursive r(n) as (select 1 union all select n + 1 from r order by n desc) select * from r
--# describe
with recursive r(n) as (select 1 union all select n + 1 from r limit 1 + 2) select * from r
--# describe
with recursive r(n) as (select 1 union all select n + 1 from r offset 1) select * from r
--# describe
with recursive w1 as (select n from w2), w2 as (select x n from w3), w3 as (select n x from w1) select * from w1
--# describe
with recursive a1 as (select 1 n), w1 as (select n from w2), w2 as (select n from w1) select * from a1
--# describe
with recursive r(a, b) as (select 1, '101'::bit(3) union select a + 1, b from r where a < 3) select * from r
--# describe
select a from t union select 1 for update
--# describe
(select a from t for update) union select 1
--# describe
select a from t union (select 1 into nw)
--# describe
select a from t union (select 1 for update)
--# describe
select lag(sum(a) over ()) over () from t
--# describe
select a from t where row_number() over () = 1
--# describe
with q as (select b from t) select * from r, q
--# describe
with q as (insert into w values (1)) select * from q
--# describe
with q as (update t set b = 'x') select a from t, q
--# describe
with recursive q as (delete from t) select 1 from q
--# describe
select 1 from (with q as (delete from t returning a) select * from q) x
--# describe
with q as (delete from t returning a), q as (select 1) select 1
--# describe
with q(a, b) as (delete from t returning a) select a from q
--# describe
with q(x) as (delete from t returning a, b) select a from q
--# describe
insert into t (a) values (1) on conflict do update set b = 'x'
--# describe
insert into t (a) values (1) on conflict (a) do update set a = 1, a = 2
--# describe
insert into t (a) values (1) on conflict (a) do update set nope = 1
--# describe
insert into t (a) values (1) on conflict (a) do update set b = count(*)
--# describe
insert into t (a) values (1) on conflict (a) do update set b = row_number() over ()
--# describe
insert into t (a) values (1) on conflict (a) do update set c = 'x'::text
--# describe
insert into t (a) values (1) on conflict (a) do update set b = 'x' where a > 0
--# describe
insert into t (a) values (1) on conflict (nope) do nothing
--# describe
insert into t (a) values (1) on conflict on constraint nope do nothing
--# describe
insert into t as excluded (a) values (1) on conflict (a) do update set b = 'x'
--# describe
insert into t (a) values (1) on conflict (a) do nothing returning excluded.a
--# describe
select a from t, u for update of nope
--# describe
select count(*) from t for update
--# describe
select a from t group by a for share
--# describe
select generate_series(1, 2) from t for no key update
--# describe
select a from (select distinct a from t) q for update
--# describe
select a from t left join u on a = x for update
--# describe
select a from t left join u on a = x for update of t
--# describe
select a from t left join u on a = x for key share of u
--# describe
select x from generate_series(1, 2) x for update
--# describe
select x from generate_series(1, 2) x for update of x
--# describe
with q as (select a from t) select a from q for update of q
--# describe
select * from (values (1)) v for share of v
--# describe
select a from t t1 join t t2 using (a) for update of t
--# describe
select a from (t t1 join t t2 using (a)) j for update of j
--# describe
with recursive a(x) as (select case when true then (select y from b) else 0 end), b(y) as (select x from a) select x from a
--# describe
with recursive a(x) as (select case (select y from b) when 1 then 2 else 0 end), b(y) as (select x from a) select x from a
--# describe
with recursive a(x) as (select case 1 when 1 then 2 else (select y from b) end), b(y) as (select x from a) select x from a
--# describe
with recursive a(x) as (select 1 where true and exists (select y from b)), b(y) as (select x from a) select x from a
--# describe
with recursive a(x) as (select 1 where row(1, 2) = row((select y from b), 2)), b(y) as (select x from a) select x from a
--# describe
with recursive a(x) as (select g from generate_series(1, (select y from b)) g), b(y) as (select x from a) select x from a
--# describe
with recursive a(x) as (select 1 where 1 in (3, (select y from b))), b(y) as (select x from a) select x from a
--# describe
with recursive a(x) as (select a from t b for update of b), b(y) as (select x from a) select x from a
--# describe
with recursive a(x) as (update t set b = (select y from b) returning a), b(y) as (select x from a) select x from a
--# describe
with recursive a(x) as (update t set b = 1 where a in (select y from b) returning a), b(y) as (select x from a) select x from a
--# describe
with recursive a(x) as (update t set b = 1 from b where a = y returning a), b(y) as (select x from a) select x from a
--# describe
with recursive a(x) as (update t set (b, c) = (select y, 'x' from b) returning a), b(y) as (select x from a) select x from a
--# describe
with recursive r(n) as (select 1 union all (select n from r except select n from r order by (select max(n) from r))) select n from r
--# describe
with recursive r(n) as (select 1 union all (select n from r intersect select a from t left join r on true order by (select max(n) from r))) select n from r
--# describe
with recursive r(n) as (select 1 union all (select 1 except all (select n from r intersect select 2 order by (select max(n) from r)))) select n from r
--# describe
with recursive r(n) as (select 1 union all (select 1 intersect all (select n from r except select 2 order by (select max(n) from r)))) select n from r
--# describe
with recursive r(n) as (select 1 union all (select n from r intersect all select n from r)) select n from r
--# describe
with recursive r(n) as (select 1 union all (select n from r intersect select n from r)) select n from r
--# describe
with recursive r(n) as (select 1 union all (select n from r except all select 1)) select n from r
--# describe
with recursive r(n) as (select 1 union all (select a from t left join r on true union select 2 order by (select max(n) from r))) select n from r
--# describe
with recursive r(n) as (select 1 union all select n + 1 from r order by n desc) select n from r
--# describe
with recursive r(n) as (select 1 union all select n + 1 from r order by 1 limit 3) select n from r
--# describe
with recursive r(n) as (select 1 union all select n + 1 from r offset 3) select n from r
--# describe
select 1 union (select 2 into q)
--# describe
select row_number() over w from t window w as (order by a range between current row and unbounded preceding)
--# describe
select sum(a) over (order by c range between 1 preceding and current row) from t
--# describe
select sum(a) over (order by b range between 'x' preceding and current row) from t
--# describe
select sum(a) over (order by b range between 1.5 preceding and current row) from t
--# describe
select sum(a) over (order by array[a] range between 1 preceding and current row) from t
--# describe
insert into t (a) values (1) on conflict (d) do nothing
--# describe
insert into t (a) values (1) on conflict on constraint nope do nothing
--# describe
insert into t (a) values (1) on conflict (a) do update set b = nope
--# describe
insert into t (a) values (1) on conflict (a) do update set b = excluded.nope
--# describe
insert into t (a, b) values (1, 2, 3)
--# describe
insert into t (a, b, c) values (1, 2)
--# describe
insert into t (a, b) select 1
--# error
select ('abc'::name)[0:1]
--# error
select ('abc'::name)[true]
--# error
select pg_typeof()
--# error
select pg_typeof(1, 2)
--# error
select pg_typeof(distinct 1)
--# error
select pg_typeof(nope)
--# error
select pg_typeof(1) over ()
--# error
select pg_typeof(a), count(*) from t
--# error
select pg_typeof(a) from t group by b
--# error
select b from t group by b having pg_typeof(a) is not null
--# error
select (u).nosuch from u
--# error
select (row(1, 2)).f3
--# error
select (s.r).nosuch from (select row(1, 2) r) s
--# error
select u + 1 from u
--# error
select abs(u) from u
--# error
select sum(u) from u
--# error
select row(1, 2) = row(1)
--# error
select row() = row()
--# error
select row(1, 2) + row(1, 3)
--# error
select row(1, 2) || row(1, 3)
--# error
select row(1, 2) ~ row(1, 3)
--# error
select row(1, 2) is distinct from row(1)
--# error
select (1, 2) in ((1, 2, 3))
--# error
select row(1, json '1') = row(1, json '1')
--# error
select case when true then t else u end from t, u
--# error
select u from u group by x
--# error
select u from u union select x from u
--# error
select u[1] from u
--# error
select u::int from u
--# error
select row(1, 2)::int
--# error
select 5::u
--# error
select row(1)::u
--# error
select row(1, 2, 3, 4)::u
--# error
select row(1, 2, date '2020-01-01')::u
--# error
select 1 where row(1, 2)
--# error
select u is true from u
--# error
select nosuch(u) from u
--# error
select x.a from (select 1 a, 2 a) x
--# error
select row_to_json(1)
--# error
select * from u, lateral (values (u.*, 1), (3, 'c')) v
--# error
select min(u) + 1 from u
--# error
select json '1' = row(1)
--# error
select u.x.y from u
--# error
select unnest(row(1, 2))
--# error
select a from t p full join (select x as a from u) q using (a) group by p.a
--# error
select a from t p full join (select x as a from u) q using (a) group by q.a
--# error
select a + 1 from t p full join (select x as a from u) q using (a) group by b
--# error
select q.a from t p full join (select x as a from u) q using (a) group by a
--# error
select count(*) from t p full join (select x as a from u) q using (a) having a > 1
--# error
select (select count(*) from s where k = a) from t p full join (select x as a from u) q using (a) group by p.a
--# error
select a from t p left join (select x::int8 as a from u) q using (a) group by q.a
--# error
select a from t p full join (select x as a from u) q using (a) group by p.a order by a

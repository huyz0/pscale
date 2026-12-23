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

create table t (a int primary key, b text, c numeric(10,2), d boolean, e bigint, f float8, g varchar(20), h date, i smallint, j timestamp, k char(5), r real);
create table u (x int, y text, z numeric, primary key (x, y));
create table v (id bigint primary key, a int not null, s varchar(10) default 'none', n numeric(6,3));
create table w (a int, b text, c int);
create table "Mixed" ("Col" int, other text);
create schema s2;
create table s2.t (a int8, q text);
create index t_b on t (b);
create index v_a on v (a);
create table arr (a int[], b text[], v varchar(5)[], n numeric(6,2)[], ts timestamp(3)[]);
create table jdoc (id int, j jsonb, t json);
--# describe
select * from t
--# describe
select a, b from t
--# describe
select t.a, t.* from t
--# describe
select a as x, b as "Y", c from t
--# describe
select 1
--# describe
select 1, 2.5, 'x', null, true, false
--# describe
select 2147483647, 2147483648, 9223372036854775807, 9223372036854775808
--# describe
select 1e5, 1.0e-3, .5, 5., 0.0
--# describe
select -1, -2147483648, - 2.5, +3
--# describe
select 'abc'::text, 'abc'::varchar, 'abc'::varchar(2), 'abc'::char(2), 'abc'::bpchar
--# describe
select '1'::int, '1'::int2, '1'::int8, '1'::numeric, '1'::numeric(5,2), '1'::float4, '1'::float8
--# describe
select '2024-01-02'::date, '2024-01-02 03:04:05'::timestamp, 'true'::bool
--# describe
select cast('1' as integer), cast(1 as text), cast(2.5 as int), cast(a as numeric(4,1)) from t
--# describe
select a::text, c::int, f::numeric, b::varchar(3), g::text, i::int8, e::int2, k::text from t
--# describe
select a + 1, a - e, a * c, a / f, a % 2, e + i, i + i, c + f, r + f, r + c from t
--# describe
select a = 1, a < e, c > f, b = g, g = k, b < 'x', h = '2024-01-01', j > h from t
--# describe
select b || g, b || a, a || b, g || g, k || k, b || null from t
--# describe
select a + null, null + a, null::int + null, b || 'x' from t
--# describe
select abs(a), abs(c), abs(f), abs(i), abs(e), abs(r) from t
--# describe
select round(c), round(c, 1), round(f), round(a), trunc(c), trunc(f), floor(c), ceil(f), ceiling(a) from t
--# describe
select sqrt(f), sqrt(c), sqrt(a), power(a, 2), power(c, 2), mod(a, 3), mod(e, a), sign(c), div(c, 2) from t
--# describe
select lower(b), upper(g), length(b), length(k), char_length(g), octet_length(b) from t
--# describe
select substr(b, 2), substr(b, 2, 3), substring(b from 2 for 3), substring(b, 1, 2) from t
--# describe
select btrim(b), ltrim(b, 'x'), rtrim(g), replace(b, 'a', 'b'), strpos(b, 'a'), left(b, 2), right(g, 1) from t
--# describe
select repeat(b, 2), reverse(g), starts_with(b, 'a'), initcap(b), lpad(b, 5), rpad(g, 3, '*') from t
--# describe
select split_part(b, ',', 1), translate(b, 'ab', 'cd'), ascii(b), chr(65), concat(a, b, c), concat_ws(',', a, b) from t
--# describe
select gcd(a, 4), lcm(e, 2), trim_scale(c), scale(c), pi(), degrees(f), radians(f), exp(f), ln(c), log10(f), cbrt(f) from t
--# describe
select coalesce(a, e), coalesce(b, 'x'), coalesce(null, 1), coalesce(c, a, f), coalesce(g, b) from t
--# describe
select nullif(a, 1), nullif(b, g), nullif(c, 0), nullif(1, 2.5) from t
--# describe
select case when a > 1 then 'x' else 'y' end, case a when 1 then 1.5 when 2 then 2 end from t
--# describe
select case when d then a else e end, case when d then g else b end, case when d then null end from t
--# describe
select case when d then 1 else null end, case b when 'x' then true else false end from t
--# describe
select a is null, b is not null, d is true, d is not false, d is unknown, a is distinct from e from t
--# describe
select a in (1, 2, 3), b in ('x', 'y'), a not in (1, e), c in (1, 2.5), g in (b, 'z') from t
--# describe
select a between 1 and 10, c not between 0 and a, b between 'a' and 'z', a between symmetric 5 and 1 from t
--# describe
select b like 'a%', b not like '%x', b ilike 'A%', g like 'x', k like 'a%' from t
--# describe
select not d, d and a > 1, d or b = 'x', not (a = 1 or e = 2) from t
--# describe
select count(*) from t
--# describe
select count(*), count(a), count(distinct b), sum(a), sum(e), sum(i), sum(c), sum(f), sum(r) from t
--# describe
select avg(a), avg(e), avg(i), avg(c), avg(f), avg(r) from t
--# describe
select min(a), max(b), min(c), max(h), min(j), max(g), min(k), max(f) from t
--# describe
select bool_and(d), bool_or(d), every(d), string_agg(b, ',') from t
--# describe
select count(*) filter (where a > 1), sum(a) filter (where d) from t
--# describe
select b, count(*) from t group by b
--# describe
select b, g, sum(c) from t group by b, g having sum(c) > 0
--# describe
select b as bb, count(*) from t group by bb
--# describe
select b, count(*) from t group by 1 order by 2 desc
--# describe
select a, b, c from t group by a
--# describe
select a + 1 from t group by a + 1
--# describe
select count(*) from t having count(*) > 1
--# describe
select 1 from t having true
--# describe
select distinct b from t
--# describe
select distinct b, g from t order by b
--# describe
select distinct on (b) b, a from t order by b, a
--# describe
select a from t order by b
--# describe
select a, b from t order by 1, 2 desc nulls first
--# describe
select a from t order by a + 1 desc
--# describe
select a as z from t order by z
--# describe
select a from t limit 10
--# describe
select a from t limit 10 offset 5
--# describe
select a from t offset 3
--# describe
select a from t limit null
--# describe
select a from t limit all
--# describe
select a from t limit 2.5
--# describe
select * from t, u
--# describe
select * from t join u on t.a = u.x
--# describe
select * from t left join u on t.a = u.x
--# describe
select * from t right join u on t.a = u.x
--# describe
select * from t full join u on t.a = u.x
--# describe
select * from t cross join v
--# describe
select * from t join w using (a)
--# describe
select * from t join w using (a, b)
--# describe
select * from t natural join w
--# describe
select a, b from t natural join w
--# describe
select t.a, w.a from t join w using (a)
--# describe
select * from t left join w using (a)
--# describe
select * from t as x join t as y on x.a = y.e
--# describe
select x.a, y.b from t x, t y where x.a = y.a
--# describe
select * from t join u on a = x join v on v.a = t.a
--# describe
select * from (select a, b from t) as s
--# describe
select * from (select a, b from t) as s (p, q)
--# describe
select * from t as tt (p, q)
--# describe
select p, q, c from t as tt (p, q)
--# describe
select * from (values (1, 'a'), (2, 'b')) as v (n, m)
--# describe
select * from (values (1), (2.5)) as v
--# describe
select * from (values (1, null), (null, 'x')) v
--# describe
values (1, 2), (3, 4)
--# describe
values (1), (2.5), (null)
--# describe
values ('a'), ('b')
--# describe
values (1, 'x')
--# describe
select * from s2.t
--# describe
select a, q from s2.t
--# describe
select "Col", other from "Mixed"
--# describe
select * from "Mixed"
--# describe
select "Mixed"."Col" from "Mixed"
--# describe
select exists (select 1 from u)
--# describe
select a from t where exists (select 1 from u where u.x = t.a)
--# describe
select a from t where a in (select x from u)
--# describe
select a from t where a not in (select x from u)
--# describe
select a from t where e in (select x from u)
--# describe
select a, (select max(x) from u) from t
--# describe
select (select b from t limit 1)
--# describe
select a, (select count(*) from u where u.x = t.a) as n from t
--# describe
select a from t where a > any (select x from u)
--# describe
select a from t where a = all (select x from u)
--# describe
select a from t where b = any (select y from u)
--# describe
select (select 1) + 1
--# describe
select a from t where a = $1
--# describe
select a from t where a = $1 and b = $2
--# describe
select text($1)
--# describe
select $1::int
--# describe
select $1::text, $2::numeric(5,2)
--# describe
select a + $1 from t
--# describe
select b || $1 from t
--# describe
select a from t where c > $1
--# describe
select a from t where e = $1
--# describe
select a from t where f < $1
--# describe
select a from t where h = $1
--# describe
select a from t where j >= $1
--# describe
select a from t where g = $1
--# describe
select a from t where k = $1
--# describe
select a from t where d = $1
--# describe
select a from t where d and $1
--# describe
select a from t limit $1
--# describe
select a from t limit $1 offset $2
--# describe
select a from t where a in ($1, $2)
--# describe
select a from t where a between $1 and $2
--# describe
select a from t where b like $1
--# describe
select coalesce(a, $1) from t
--# describe
select case when $1 then 1 else 2 end
--# describe
select a from t where $1 = a and $1 = e
--# describe
select $1 = a from t
--# describe
select abs($1::int)
--# describe
select a from t where a = $1 + 1
--# describe
select a from t where c = $1 * 2
--# describe
select count(*) from t where a > $1
--# describe
insert into t values (1)
--# describe
insert into t (a, b) values (1, 'x')
--# describe
insert into t (a, b) values (1, 'x') returning *
--# describe
insert into t (a, b) values (1, 'x') returning a, b as bb, c + 1
--# describe
insert into t values ($1, $2, $3)
--# describe
insert into t (a, c) values ($1, $2)
--# describe
insert into t (a, g) values ($1, $2)
--# describe
insert into t (a, k) values (1, 'abcdefg')
--# describe
insert into t (a, c) values (1, 1.234)
--# describe
insert into t (a, e) values (1, 2), (2, 3)
--# describe
insert into t (a) select x from u
--# describe
insert into t (a, b) select x, y from u returning a
--# describe
insert into v (id, a) values (1, 2) returning *
--# describe
insert into v (id, a, s) values (1, 2, default) returning s
--# describe
insert into v values (1, 2, default, default) returning n
--# describe
insert into v (id, a) values (1, 2.7) returning a
--# describe
insert into v (id, a) values ($1, $2) returning id
--# describe
insert into t (a, d) values (1, 'true')
--# describe
insert into t (a, h) values (1, '2024-01-01')
--# describe
insert into t (a, j) values (1, '2024-01-01 00:00')
--# describe
update t set b = 'x'
--# describe
update t set b = 'x' where a = 1
--# describe
update t set b = $1 where a = $2
--# describe
update t set c = c + 1 returning c
--# describe
update t set c = 1.555 where a = 1 returning c
--# describe
update t set a = a + 1, e = e * 2 where d returning a, e, b
--# describe
update t set g = b where a = 1 returning g
--# describe
update t set k = 'x' returning k
--# describe
update v set a = $1 where id = $2 returning *
--# describe
update t as tt set b = 'y' where tt.a = 1 returning tt.b
--# describe
update t set b = default where a = 1
--# describe
delete from t
--# describe
delete from t where a = 1
--# describe
delete from t where a = $1 returning *
--# describe
delete from t where b like 'x%' returning a, b
--# describe
delete from v where id in (select x from u) returning id
--# describe
delete from t as tt where tt.a = 1 returning tt.a
--# describe
select upper(b) from t
--# describe
select count(*) as n from t
--# describe
select sum(a) as total, max(b) from t
--# describe
select a, a from t
--# describe
select *, a from t
--# describe
select t.* from t join u on t.a = u.x
--# describe
select u.* , t.a from t join u on t.a = u.x
--# describe
select a from t where a = 1
--# describe
select a from t where a = 1 and b = 'x' or c > 1
--# describe
select a from t where b is null
--# describe
select a from t where d
--# describe
select a from t where not d
--# describe
select a from t where a = e
--# describe
select a from t where c = f
--# describe
select a from t where h < j
--# describe
select a from t where b = 1::text
--# describe
select a from t where a::text = b
--# describe
select a from t where g = k
--# describe
select a from t where k = 'abc'
--# describe
select a from t where b in (select y from u where u.x > t.a)
--# describe
select a, b from t where (a, b) is not null
--# describe
select length('abc'), upper('x'), lower(null)
--# describe
select 'a' || 'b', 'a' || 1, 1 || 'a'
--# describe
select 1 + 1, 1 - 2.5, 3 * 1e2, 7 / 2, 7 % 3, 2 ^ 3
--# describe
select 1 = 1, 1 < 2.5, 'a' < 'b', true = false
--# describe
select 1 + '1', '1' + 1, 2.5 + '1'
--# describe
select date '2024-01-01', timestamp '2024-01-01 00:00'
--# describe
select int '1', numeric '1.5', text 'x', varchar 'x', bool 'true'
--# describe
select interval '1 day'
--# describe
select now()
--# describe
select current_date
--# describe
select current_timestamp
--# describe
select random()
--# describe
select row(1, 2)
--# describe
select array[1, 2]
--# describe
select a from t for update
--# describe
select a from t where a = 1 for share
--# describe
select count(*) over () from t
--# describe
select a, rank() over (order by a) from t
--# describe
with c as (select a from t) select * from c
--# describe
with recursive r(n) as (select 1 union all select n + 1 from r where n < 3) select * from r
--# describe
select a from t union select x from u
--# describe
select a from t union all select x from u
--# describe
select a from t intersect select x from u
--# describe
select a from t except select x from u
--# describe
select a from t where a = 1 union select 2
--# describe
select * from t, lateral (select t.a) s
--# describe
select * from generate_series(1, 3)
--# describe
select * from t tablesample system (10)
--# describe
select a from t group by rollup (a)
--# describe
select a from t group by cube (a, b)
--# describe
select a from t group by grouping sets ((a), ())
--# describe
select b, array_agg(a) from t group by b
--# describe
select json_build_object('a', 1)
--# describe
select a from only t
--# describe
select greatest(1, 2), least(a, e) from t
--# describe
select a from t where a = some (array[1, 2])
--# describe
select a from t fetch first 3 rows only
--# describe
select a from t order by a fetch first 3 rows with ties
--# describe
select a::regclass from t
--# describe
select pg_typeof(a) from t
--# describe
select a collate "C" from t
--# describe
select b collate "C" from t
--# describe
select b from t order by b collate "C"
--# describe
select a from t where b similar to 'x%'
--# describe
select a from t where b ~ 'x'
--# describe
select a from t where b ~* 'x'
--# describe
select xmin from t
--# describe
select ctid, a from t
--# describe
select tableoid from t
--# describe
select a from t t1 where a = (select max(a) from t t2 where t2.b = t1.b)
--# describe
select a from t where (select count(*) from u) > 0
--# describe
select max(a) + 1 from t
--# describe
select sum(a) / count(*) from t
--# describe
select avg(c)::numeric(10,2) from t
--# describe
select count(*) + sum(i) from t
--# describe
select b, sum(a) from t group by b order by sum(a) desc limit 3
--# describe
select b, max(c) - min(c) from t group by b
--# describe
select count(distinct a), count(distinct (a + 1)) from t
--# describe
select sum(distinct c) from t
--# describe
select b, count(*) filter (where d) as nd from t group by b
--# describe
select a from t where a = 1 group by a
--# describe
select a, count(*) from t group by a having a > 1
--# describe
select e, count(*) from t group by e order by e
--# describe
select h, count(*) from t group by h
--# describe
select j from t group by j
--# describe
select k, g, count(*) from t group by k, g
--# describe
select a + e from t group by a, e
--# describe
select case when a > 0 then 'p' else 'n' end as s, count(*) from t group by 1
--# describe
select lower(b) as lb, count(*) from t group by lower(b)
--# describe
select v.a, count(*) from v group by v.a
--# describe
select x, y, count(*) from u group by x, y
--# describe
select x, y, z from u group by x, y
--# describe
select a, b from t group by a order by b
--# describe
select id, s from v group by id
--# describe
select a from t group by a, b having count(b) > 1
--# describe
select 1 from t group by ()
--# describe
select a.a from t a
--# describe
select sum(a.a) from t a
--# describe
select v.* from v
--# describe
select n, n + 1, n * n, n / 2 from v
--# describe
select s, s || 'x', length(s) from v
--# describe
select x + z, x * 2, z / 3 from u
--# describe
select y || x from u
--# describe
select a * 1.0, a / 2.0, a + 0.5, e * 1.5 from t
--# describe
select f * 2, f + c, r * 2, r + 1 from t
--# describe
select i * i, i + 1, i / 2, i - e from t
--# describe
select -a, -c, -f, +a, @ a from t
--# describe
select ~ a, a & 1, a | 2, a # 3, a << 1, a >> 1 from t
--# describe
select abs(-1), abs(-1.5), abs(-1e3)
--# describe
select round(2.5), round(2.567, 2), round(2.5::float8)
--# describe
select substr('hello', 2, 3), length('hello'), upper('x')
--# describe
select coalesce(null, null), coalesce(null, 'x'), coalesce(1, 2.5)
--# describe
select nullif('a', 'b'), nullif(1, 1)
--# describe
select case when true then 1 end, case when false then 'a' else 'b' end
--# describe
select case 1 when 1 then 'a' end
--# describe
select 1 in (1, 2), 'a' in ('a', 'b'), null in (1)
--# describe
select 1 between 0 and 2, 'b' between 'a' and 'c'
--# describe
select 'abc' like 'a%', 'abc' ilike 'A%'
--# describe
select true and false, true or null, not true
--# describe
select null is null, 1 is not null, true is true
--# describe
select 1 is distinct from 2, null is not distinct from null
--# describe
select (1), ((2)), (((a))) from t
--# describe
select a from (select a from t) s where a > 1
--# describe
select s.a from (select a from t where a > 1) s join u on s.a = u.x
--# describe
select * from (select a, count(*) from t group by a) s
--# describe
select * from (select a, count(*) as n from t group by a) s where n > 1
--# describe
select * from (select distinct b from t) s
--# describe
select * from (select a from t order by a limit 5) s
--# describe
select * from (select * from t) s (a1, b1)
--# describe
select z.* from (select 1 as one, 'x' as two) z
--# describe
select a, b from t where a = 1 order by b limit 1
--# describe
select t.a from t, u where t.a = u.x and u.y = 'x'
--# describe
select t.a, v.s from t join v on t.a = v.a where v.id > 10
--# describe
select t.a from t left join u on t.a = u.x where u.x is null
--# describe
select t.a, u.y from t left join u on t.a = u.x and u.y = 'x'
--# describe
select * from t join u on true
--# describe
select * from w join (select a, max(c) from w group by a) m using (a)
--# describe
select count(*) from t join u on t.a = u.x join v on v.a = u.x join w on w.a = t.a
--# describe
select a from t where a = 1 and a = 2
--# describe
select * from v where id = 1
--# describe
select * from v where id = $1
--# describe
select * from v where a = $1 and s = $2
--# describe
select * from u where x = $1 and y = $2
--# describe
select n from v where n > $1
--# describe
select b, (select count(*) from u where u.y = t.b) from t group by b
--# describe
select b, exists (select 1 from u where u.y = t.b order by x limit 1) from t group by b
--# describe
select b from t group by b having exists (select 1 from u join v on u.x = v.a where u.y = t.b)
--# describe
select b, (select x from (values (1)) vv (x) where x = length(t.b)) from t group by b
--# describe
select count(*), (select count(*) from u) from t
--# describe
select b, (select max(x) from u where u.y = t.b group by u.y) from t group by b
--# describe
select b, (select sum(z) filter (where u.y = t.b) from u) from t group by b
--# describe
select max(a) from t where (select count(*) from u) > 1
--# describe
select b, (select t.b) from t group by b
--# describe
select upper(b), substr('abc', $1) from t
--# describe
select coalesce($1, 1)
--# describe
select round($1::numeric, 2)
--# describe
select length($1)
--# describe
select a from t where a in (select x from u where x > $1)
--# describe
select array(select 1)
--# describe
select count(a order by a) from t
--# describe
select percentile_cont(0.5) within group (order by a) from t
--# describe
insert into t (a) values (default)
--# describe
insert into v (id, a) select x, x from u returning s, n
--# describe
insert into t select * from t
--# describe
insert into t (a, b) values ($1, $2), ($3, $4)
--# describe
update t set (b, g) = ('x', 'y')
--# describe
update t set b = (select y from u limit 1) where a = 1
--# describe
delete from t where a in (select x from u where u.y = t.b)
--# describe
values (1, 'a') order by 1
--# describe
values (2), (1) limit 1 offset 1
--# describe
select * from (values (1), (2)) vv (x) order by x desc limit 1
--# describe
values ($1::int), (2)
--# describe
select a from t where d is not true or d is false or d is not unknown
--# describe
select a from t where b not ilike 'x'
--# describe
select a from t where a not between symmetric 1 and 2
--# describe
select a from t where a is not distinct from e
--# describe
select nullif(null, 1), nullif('a', 'a')
--# describe
select a from t where b like 'x' escape '!'
--# describe
select 1 from t t1 join t t2 using (a) join w using (a)
--# describe
select * from t full join w using (a)
--# describe
select * from t left join w on true right join v on true
--# describe
select * from (t join w using (a)) as j
--# describe
select j.a from (t join w using (a)) as j
--# describe
select * from u natural left join w
--# describe
select x from u where x = (select a from t where t.a = u.x)
--# describe
select percentile_disc(0.5) within group (order by b), percentile_disc('{0.5}') within group (order by b), mode() within group (order by c) from t
--# describe
select percentile_cont(0.5) within group (order by c) from t
--# describe
select percentile_cont(0.5, 0.6) within group (order by a) from t
--# describe
select percentile_cont() within group (order by a) from t
--# describe
select percentile_cont(0.5, a) from t
--# describe
select mode(a) from t
--# describe
select mode() from t
--# describe
select mode(1) within group (order by a) from t
--# describe
select mode() within group (order by a, b) from t
--# describe
select percentile_cont(0.5) within group (order by a, b) from t
--# describe
select rank(1) within group (order by a, b) from t
--# describe
select rank(1, 2, 3) within group (order by a) from t
--# describe
select rank() within group (order by a) from t
--# describe
select rank('x') within group (order by a) from t
--# describe
select rank(1) within group (order by c) from t
--# describe
select rank(true) within group (order by a) from t
--# describe
select percentile_disc(a) within group (order by b) from t
--# describe
select b, percentile_disc(b + a) within group (order by b) from t group by b
--# describe
select a, percentile_disc(a) within group (order by b), sum(b) from t group by b
--# describe
select 1 from t having percentile_disc(a) within group (order by b) > 0
--# describe
select percentile_disc(sum(a)) within group (order by b) from t
--# describe
select percentile_disc(0.5) within group (order by sum(a)) from t
--# describe
select current_setting('a'), current_setting('a', true), set_config('a', 'b', false), version(), pg_sleep(1), pg_sleep_for('1 s'), pg_sleep_until('now')
--# describe
select current_setting($1), set_config($2, $3, $4), pg_sleep($5)
--# describe
select a from t where current_setting('app.a')::int = a
--# describe
select pg_sleep('x')
--# describe
select version(1)
--# describe
select set_config('a', 'b')
--# describe
select percentile_disc(0.5) within group (order by a) filter (where sum(a) > 0) from t
--# describe
select a from t where percentile_disc(0.5) within group (order by a) > 1
--# describe
select percentile_disc(0.5) within group (order by 'x') from t
--# describe
select percentile_disc(0.5) within group (order by generate_series(1, a)) from t
--# describe
select percentile_disc(generate_series(1, 2)) within group (order by a) from t
--# describe
select percentile_disc(0.5) within group (order by a) over () from t
--# describe
select mode() within group (order by a) over () from t
--# describe
select percentile_disc(0.5) within group (order by '[1]'::json) from t
--# describe
select percentile_disc('{0.5}') within group (order by '{1}'::int4[]) from t
--# describe
select sum(a) within group (order by b) from t
--# describe
select percentile_disc(p => 0.5) within group (order by a) from t
--# describe
select percentile_disc($1) within group (order by a) from t
--# describe
select rank($1) within group (order by a), rank($2, 1) within group (order by c, a) from t
--# describe
select percentile_disc((select a)) within group (order by b) from t
--# describe
select row_number() within group (order by a) from t
--# describe
select abs(1) within group (order by a) from t
--# describe
select cume_dist(1) from t
--# describe
select rank(1) from t
--# describe
select rank(mode() within group (order by a)) within group (order by a) from t
--# describe
select sum(percentile_disc(0.5) within group (order by a)) from t
--# describe
select sum(rank(1) within group (order by a, b)) from t
--# describe
select sum(sum(a) within group (order by a)) from t
--# describe
select x.* from u x
--# describe
select u from u
--# describe
select * from w where (a, b) = (1, 'x')
--# describe
select a from t where a = 1 and exists (select 1 from u where u.x = t.a and u.y = t.b)
--# describe
select x, count(*) from u group by x having count(*) > (select count(*) from v where v.a = u.x)
--# describe
select a from t where c > (select avg(z) from u)
--# describe
select a::int2, a::float4, a::bool from t
--# describe
select e::int4, i::numeric(3,0), f::int8, r::float8, c::float8 from t
--# describe
select b::int, g::date, k::varchar from t
--# describe
select h::timestamp, j::date, h::text, j::text from t
--# describe
select d::text, d::int, a::bytea from t
--# describe
select 'x'::bytea, '\x00'::bytea
--# describe
select a from t order by b collate "C"
--# describe
select a from t where a = 1 order by a nulls last limit 5
--# describe
select a from t order by a using <
--# describe
select count(*) from t group by ()
--# describe
select a from w natural join (select a, 1 as z from t) s
--# describe
select * from t inner join u on t.a = u.x left outer join v on v.a = u.x
--# describe
select current_user
--# describe
select session_user
--# describe
select current_schema
--# describe
select localtimestamp
--# describe
select g from t union all select g from t
--# describe
select g from t union select s from v
--# describe
select g from t union select k from t
--# describe
select s from v union select 'x'::char(10)
--# describe
select case when d then g else g end, coalesce(g, g), coalesce(g, s) from t, v
--# describe
select public.t.a from t
--# describe
select s2.t.a from t
--# describe
select public.t.a from s2.t
--# describe
select public.t.a from t x
--# describe
select public.t.a from public.t
--# describe
update w set a = 1 returning public.w.a
--# describe
update w x set a = 1 returning public.w.a
--# describe
select nosuch.t.a from t
--# describe
select '1'::t.a%type
--# describe
select '1'::v.s%type
--# describe
select a, (select count(*) from u group by y having count(*) > a limit 1) from t
--# describe
select array(select 1)
--# describe
select (select a from t limit 1), (select 1 as q), (select 1), (select a + 1 from t limit 1)
--# describe
select (select 1 as q) as r
--# describe
select a x, a x from t order by x
--# describe
select lag(a, 1, 2.5) over () from t
--# describe
select a, b, v, n, ts from arr
--# describe
select a[1], v[1], n[1], ts[1], v[1:2], n[:] from arr
--# describe
select a[$1], b[$2:$3] from arr
--# describe
select a = $1, b @> $2, a || $3 from arr
--# describe
select 1 from arr where 5 = any ($1)
--# describe
select 1 from t where a = any ($1) and b = any ($2) and e <> all ($3)
--# describe
select 1 from t where g = any ($1)
--# describe
select array[$1, 1], array[$2, $3]
--# describe
select $1::int[], $2::varchar(3)[], array[$3]::numeric(4,1)[]
--# describe
select array['ab'::varchar(3), 'c'::varchar(3)], array['ab'::varchar(3), 'c'::varchar(4)], array[1.5::numeric(4,2)]
--# describe
select array_append(a, $1), array_position(b, $2), array_length($3, 1) from arr
--# describe
select array_append($1, $2)
--# describe
select array_append($1, 1), array_cat(a, $2) from arr
--# describe
select array_to_string(a, ','), cardinality(b), string_to_array(b[1], ','), array_fill(1.5, array[2]) from arr
--# describe
select array_agg(a) from arr
--# describe
select coalesce(v, '{}'), case when true then n end, nullif(v, v) from arr
--# describe
select a from arr union all select '{1}'
--# describe
select v from arr union all select v from arr
--# describe
select max(v), min(n), any_value(ts) from arr
--# describe
select array[a, a], array[a[1]] from arr
--# describe
select array[1, a] from arr
--# describe
select array[array[1], 2]
--# describe
select array[] || 1
--# describe
select a || b from arr
--# describe
select a @> b from arr
--# describe
select a[1.5::numeric], a[1::bigint] from arr
--# describe
select a[b[1]] from arr
--# describe
select 1 = any (a[1]) from arr
--# describe
select 'x' = any (a) from arr
--# describe
select a = any (a) from arr
--# describe
select a < b from arr
--# describe
select a::text[], a::text, a::date[] from arr
--# describe
select n::int[], n::text[]::numeric(3)[] from arr
--# describe
select b::json[] from arr
--# describe
insert into arr (a, b, v) values ('{1}', '{a}', '{b}'), (array[1, 2], $1, $2)
--# describe
insert into arr (a) values (array['x'])
--# describe
insert into arr (a) values (array[1.5])
--# describe
insert into arr (b) values (array[1])
--# describe
insert into arr (a) values ('x'::text)
--# describe
update arr set a = $1, n = array[1, $2], v = b where b[1] = $3
--# describe
update arr set v = a
--# describe
select * from arr where a
--# describe
select x[1] from (values (array[1]), (null)) v(x)
--# describe
select sum(a) from arr
--# describe
select a::int from arr
--# describe
select '{}'::int[][], '{}'::int[2][3], '{}'::text array
--# describe
select '{}'::nope[], '{}'::int4range[]
--# describe
select '{}'::"int4"[], '{}'::pg_catalog.int8[], '{}'::"_int4"
--# describe
select '{}'::_int4[]
--# describe
select concat(a, 1), format('%s', a), num_nulls(a, b) from arr
--# describe
select row_number() over (), a[1] from arr
--# describe
select width_bucket(1, a), width_bucket(1.5, a) from arr
--# describe
select abs(a) from arr
--# describe
select length(b) from arr
--# describe
select upper(b[1]) from arr
--# describe
select case when d then c end, case when d then c else c end, case when d then g end from t
--# describe
select (a).* from arr
--# describe
select (a[1]).b from arr
--# describe
select (a)[1].b from arr
--# describe
select (a).b.c from arr
--# describe
select (a[1:2]).*, 1 from arr
--# describe
select array[1] = any ('{1}')
--# describe
select array[1] <> all (null)
--# describe
select array[1] = any ($1)
--# describe
select array[1] = any (array[array[1]])
--# describe
select array[1] || any ('{1}')
--# describe
select null::int4(3)
--# describe
select null::pg_catalog.int4(3)
--# describe
select null::int4(3)[]
--# describe
select null::_int4(3)
--# describe
select null::text(3)
--# describe
select null::pg_catalog.nope
--# describe
select null::pg_catalog.nope[]
--# describe
select null::nope[]
--# describe
select a[1] from arr group by b
--# describe
select a[cardinality(b):2] from arr group by a
--# describe
select array[b] from arr group by a
--# describe
select (array[1, a[1]])[2] from arr group by b
--# describe
select count(b), a[array_length(array[b], 1)] from arr group by a
--# describe
select string_agg(distinct b, ',' order by a) from t
--# describe
select string_agg(distinct b, ',' order by b::varchar) from t
--# describe
select string_agg(distinct b::varchar, ',' order by b) from t
--# describe
select string_agg(distinct b::varchar, ',' order by b::varchar) from t
--# describe
select array_agg(distinct a order by a, b) from t
--# describe
select array_agg('x') from t
--# describe
select array_agg(null) from t
--# describe
select array_agg($1) from t
--# describe
select string_agg(a, ',') from t
--# describe
select string_agg(b) from t
--# describe
select string_agg(b, 1) from t
--# describe
select string_agg('a', 'b')
--# describe
select array_agg(a, b) from t
--# describe
select array_agg(a order by bount(*)) from t
--# describe
select array_agg(a order by b using <) from t
--# describe
select array_agg(a order by 5) from t
--# describe
select array_agg(a order by nope) from t
--# describe
select array(select a, b from t)
--# describe
select array(select t from t)
--# describe
select array(select null::void)
--# describe
select array(select array[a] from t), array(select b::varchar(3) from t)
--# describe
select array_agg(a order by a) over () from t
--# describe
select array_agg(t) from t
--# describe
select array_agg(distinct a order by 1) from t
--# describe
select a, array_agg(b order by a) from t
--# describe
select b from t group by b order by array_agg(a order by b, a)
--# describe
select array_agg(b::varchar(2)), array_agg(c::numeric(5,1)), string_agg(b::varchar(2), ',') from t
--# describe
update arr set a[1] = 2, a[2] = 3 returning a
--# describe
update arr set a[1] = 2, a = '{}'
--# describe
update arr set a = '{}', a[1] = 2
--# describe
update arr set a[1] = 'x', b[2] = 5
--# describe
update arr set a[1] = true
--# describe
update arr set a[1:2] = 5
--# describe
update arr set a[1:2] = '{1,2}', n[1] = 1234.567, v[1] = 'abc', ts[1] = '2024-01-01'
--# describe
update arr set a['x'] = 5
--# describe
update arr set a[now()] = 5
--# describe
update arr set a[1] = default
--# describe
update arr set (a[1], a[2]) = row(1, default)
--# describe
update arr set (a[1], b[2]) = row(1, 'x')
--# describe
update arr set a.x = 1
--# describe
update arr set a[1].x = 1
--# describe
update arr set a[1:2].x = 1
--# describe
update arr set a.* = 1
--# describe
update arr set a[1].* = 1
--# describe
update t set a[1] = 1
--# describe
update t set b.x = default
--# describe
update arr set a[nope] = 1
--# describe
update arr set a[count(*)] = 1
--# describe
update arr set a[1][1][1][1][1][1][1] = 1
--# describe
update arr set a[$1] = $2, b[$3:] = $4
--# describe
insert into arr (a[1], a[2], b[1:2]) values (1, 2, '{x,y}') returning *
--# describe
insert into arr (a[1], a) values (1, '{}')
--# describe
insert into arr (a, a[1]) values ('{}', 1)
--# describe
insert into arr (a[1], a[1]) select a, c from t
--# describe
insert into arr (a[1]) values (default)
--# describe
insert into arr (a[1]) values (1), (default)
--# describe
insert into arr (a[1]) values ('x')
--# describe
insert into arr (a[1]) values (true)
--# describe
insert into arr (a[1]) select true
--# describe
insert into arr (a[a[1]]) values (1)
--# describe
insert into arr (a[count(*)]) values (1)
--# describe
insert into arr (a[max(1) over ()]) values (1)
--# describe
insert into arr (a.x) values (1)
--# describe
insert into t (a[1]) values (1)
--# describe
insert into arr (a[$1], b[2]) values ($2, $3), (5, 'x')
--# describe
insert into arr (n[1:2][3]) values ('{{1}}')
--# describe
select a[now()] from arr
--# describe
select a[1:true] from arr
--# describe
insert into arr values (b)
--# describe
insert into arr select aa
--# describe
insert into arr select arr.a
--# describe
insert into t (a, c, h) select '5', $1, '2024-01-01' from u order by 2 returning a
--# describe
insert into t (a) select 'x'
--# describe
insert into t (a, b) select distinct '5', x::text from u limit 1
--# describe
select abs(variadic 1)
--# describe
select abs(variadic array[1])
--# describe
select concat(variadic 1)
--# describe
select concat(variadic '{a}')
--# describe
select concat(variadic $1)
--# describe
select concat(1, variadic array[1])
--# describe
select concat_ws(',', 1, variadic array[1])
--# describe
select max(variadic 1), max(variadic array[1]), count(variadic array[1])
--# describe
select nope(variadic array[1])
--# describe
select nope(1, variadic array[1])
--# describe
select concat(variadic a := array[1])
--# describe
select array_append(array[1], variadic 2)
--# describe
select concat_ws($1, variadic a), format($2, variadic b), num_nulls(variadic v) from arr
--# describe
select make_interval(variadic 1)
--# describe
select format(variadic 'a')
--# describe
select format(variadic array['a'])
--# describe
select string_agg(distinct b, ',' order by b, ',') from t
--# describe
select string_agg(distinct b, $1 order by b, $1) from t
--# describe
select string_agg(distinct b::varchar, ',' order by b::varchar) from t
--# describe
select count(distinct 'a' order by 'a'), count(distinct null order by null) from t
--# describe
select count(distinct 'a' order by 'a'::text) from t
--# describe
select g, x.*, y.z from generate_series(1, 3) g, unnest(array['a', 'b']) with ordinality x(e, n), generate_series(1::numeric, 2, 0.5) as y(z)
--# describe
select generate_series(1, a), unnest(array[a, 2]) + 1 as p, b from t order by a, 1 desc limit 3
--# describe
select * from t left join generate_series(1, a) s(n) on n > 1
--# describe
select * from rows from (generate_series(1, 2), unnest(array['a'], array[1.5])) with ordinality
--# describe
select * from arr, unnest(a, b, ts) u(p, q, s)
--# describe
select * from upper('a'), current_date, length('abc') as n
--# describe
select generate_subscripts(a, 1), generate_series(now(), now(), '1 day') from arr
--# describe
select string_to_table('a,b', ','), count(*) from t group by 1
--# describe
select '1'::json, '1'::jsonb, null::jsonb[], array['1'::json]
--# describe
select $1::jsonb, $2::json, $3 = '1'::jsonb
--# describe
select '1'::json = '1'::json
--# describe
select '1'::json = '1'
--# describe
select '1'::json = '1'::jsonb
--# describe
select x from (values ('1'::json)) v(x) order by x
--# describe
select x from (values ('1'::json)) v(x) group by x
--# describe
select distinct x from (values ('1'::json)) v(x)
--# describe
select count(distinct x) from (values ('1'::json)) v(x)
--# describe
select max('1'::jsonb)
--# describe
select '1'::jsonb + 1
--# describe
select '1'::jsonb || 'a'::text, 'a'::text || '1'::jsonb, 'a' || '1'::json
--# describe
select 1::jsonb
--# describe
select true::json
--# describe
select '1'::json::int
--# describe
select '1'::json in ('1', '2')
--# describe
select '1'::json is distinct from '1'::json
--# describe
select nullif('1'::json, '1')
--# describe
select coalesce('1'::json, '1'::jsonb)
--# describe
select '{'::jsonb
--# describe
select 'x'::json
--# describe
select length('1'::jsonb)
--# describe
select '1'::jsonb @> '1'::json
--# describe
select '1'::json @> '1'
--# describe
select '1'::jsonb between 0 and 1
--# describe
select '{1}'::json[] = '{1}'::json[]
--# describe
select '{1}'::json[] < '{1}'::json[]
--# describe
select x from (values ('{1}'::json[])) v(x) order by x
--# describe
select distinct x from (values ('{1}'::json[])) v(x)
--# describe
select '{"a": 1}'::jsonb -> 'a', '{"a": 1}'::json ->> 'a', '[1]'::jsonb -> 0, '[1]'::json ->> -1
--# describe
select '{"a": 1}' -> 'a'
--# describe
select '{"a": 1}'::jsonb -> 1.5
--# describe
select '{"a": 1}'::jsonb -> $1, $2 ->> 'a'
--# describe
select $1::jsonb #> $2, '{}'::json #>> '{a,b}', $1 ? $3
--# describe
select '{}'::json ? 'a'
--# describe
select '{}'::jsonb ?| array['a'], '{}'::jsonb ?& '{a}', '{}'::jsonb ?| 'a'
--# describe
select jsonb_extract_path('{}', 'a'), json_extract_path_text('{}', 'a', 'b'::varchar)
--# describe
select jsonb_extract_path('{}')
--# describe
select jsonb_extract_path('{}', 1)
--# describe
select jsonb_extract_path('{}', variadic array['a', 'b']), json_extract_path('{}', variadic '{a}')
--# describe
select jsonb_extract_path('{}', 'a', variadic array['b'])
--# describe
select jsonb_extract_path('{}', variadic 'a'::text)
--# describe
select jsonb_extract_path(from_json => '{}', path_elems => array['a'])
--# describe
select jsonb_extract_path(from_json => '{}', variadic path_elems => array['a'])
--# describe
select jsonb_extract_path('{}', $1, $2)
--# describe
select jsonb_typeof('1'), json_typeof('1'), jsonb_array_length('[]'), json_array_length('[]')
--# describe
select jsonb_typeof('1'::json)
--# describe
select x -> 'a' -> 0 ->> 'b' from (values ('{}'::jsonb)) v(x) where x ? 'a' group by x order by x -> 'a'
--# describe
select jsonb_extract_path(path_elems => array['a'], variadic from_json => '{"a": 1}'::jsonb)
--# describe
select data from pg_logical_slot_get_changes('s', null, null)
--# describe
select '{}'::jsonb || '[]', '{}'::jsonb || '[]'::jsonb, '{}'::jsonb - 'a', '{}'::jsonb - 1, '{}'::jsonb - '{a}'::text[], '{}'::jsonb #- '{a}'
--# describe
select '{}'::json || '{}'
--# describe
select '{}'::json - 'a'
--# describe
select '{}'::jsonb || 'a'::text
--# describe
select '{}'::jsonb || 1
--# describe
select jsonb_set('{}', '{a}', '1'), jsonb_set('{}', '{a}', '1', false), jsonb_insert('{}', '{a}', '1'), jsonb_insert('{}', '{a}', '1', insert_after => true)
--# describe
select jsonb_set_lax('{}', '{a}', null), jsonb_set_lax('{}', '{a}', null, true, 'delete_key'), jsonb_set_lax('{}', '{a}', null, null_value_treatment => 'return_target')
--# describe
select jsonb_set('{}', '{a}')
--# describe
select jsonb_set('{}', 'a'::text, '1')
--# describe
select json_strip_nulls('{}'), jsonb_strip_nulls('{}'), json_object('{}'), json_object('{a}', '{b}'), jsonb_object('{a,b}'), jsonb_object('{a}', '{b}')
--# describe
select jsonb_delete('{}', 'a'), jsonb_delete('{}', 'a', 'b'), jsonb_delete('{}', variadic array['a']), jsonb_delete('{}'::jsonb, 1), jsonb_concat('{}', '{}'), jsonb_delete_path('{}', '{a}')
--# describe
select jsonb_set($1, $2, $3, $4), $5 || '{}'::jsonb, $6::jsonb - $7
--# describe
select to_json(1), to_jsonb('a'::text), to_json('a'), to_jsonb(null), array_to_json('{1}'::int[]), array_to_json(array['a'], true)
--# describe
select json_build_array(), json_build_object(), jsonb_build_array(), jsonb_build_object(), json_build_array(1, 'a', null, array[1.5]), jsonb_build_object('a', 1, 'b', now())
--# describe
select json_build_object(variadic array['a', 'b']), jsonb_build_array(variadic '{1,2}'::int[])
--# describe
select json_build_array(variadic 1)
--# describe
select array_to_json(1)
--# describe
select json_build_object('a', $1)
--# describe
select to_json($1)
--# describe
select to_jsonb($1::date), jsonb_build_array($2::text, $1)
--# describe
select json_agg(x), jsonb_agg(x order by x desc), json_agg_strict(x), jsonb_agg_strict(x) from (values (1), (2)) v(x)
--# describe
select json_object_agg(x, y), jsonb_object_agg(x, y), json_object_agg_strict(x, y), json_object_agg_unique(x, y), json_object_agg_unique_strict(x, y) from (values (1, 'a')) v(x, y)
--# describe
select jsonb_object_agg_strict(x, y), jsonb_object_agg_unique(x, y), jsonb_object_agg_unique_strict(x, y) from (values (1, 'a')) v(x, y)
--# describe
select json_agg(distinct x) from (values ('1'::json)) v(x)
--# describe
select jsonb_agg(distinct x), json_agg(distinct x) from (values ('1'::jsonb)) v(x)
--# describe
select json_agg(1, 2)
--# describe
select json_object_agg(1)
--# describe
select json_agg()
--# describe
select jsonb_agg($1) from (values (1)) v(x)
--# describe
select json_object_agg('a', $1) from (values (1)) v(x)
--# describe
select j['a'], j[0]['b'], (j)[1], j[id], j['a'][id]['c'] from jdoc
--# describe
select ('{"a": 1}'::jsonb)['a'], ('[1]'::jsonb)[-1]
--# describe
select j[$1], j[$2::int], j[$3::text] from jdoc
--# describe
select j['a']['b'] = $1 from jdoc
--# describe
select j[1.5] from jdoc
--# describe
select j['a'][true] from jdoc
--# describe
select j[now()] from jdoc
--# describe
select j[1::bigint] from jdoc
--# describe
select j[2::smallint] from jdoc
--# describe
select j['a'::varchar], j['a'::char(3)] from jdoc
--# describe
select j[array[1]] from jdoc
--# describe
select j['{1}'::int[]] from jdoc
--# describe
select j[1:2] from jdoc
--# describe
select j['a'][:2] from jdoc
--# describe
select j[1:] from jdoc
--# describe
select j[:] from jdoc
--# describe
select j[id + 1.5] from jdoc
--# describe
select t['a'] from jdoc
--# describe
select j['a'].b from jdoc
--# describe
select j[null] from jdoc
--# describe
select j[(select id from jdoc limit 1)] from jdoc
--# describe
select id from jdoc where j['a'] = '1' group by id, j['a'] order by j['a']
--# describe
select max(j['a']) from jdoc
--# describe
select j['a'], count(*) from jdoc group by j['a']
--# describe
select j['b'], count(*) from jdoc group by j['a']
--# describe
select j[j['a']] from jdoc
--# describe
update jdoc set j['a'] = '1'
--# describe
update jdoc set j['a'] = $1, j[0]['b'] = $2 where id = $3
--# describe
update jdoc set j['a'] = 1
--# describe
update jdoc set j['a'] = 'x'::text
--# describe
update jdoc set j['a'] = t
--# describe
update jdoc set j[1.5] = '1'
--# describe
update jdoc set j[1:2] = '1'
--# describe
update jdoc set j['a'] = default
--# describe
update jdoc set j['a'] = '1', j = '2'
--# describe
update jdoc set j['a'].b = '1'
--# describe
update jdoc set t['a'] = '1'
--# describe
update jdoc set j['a'] = null, j[$1] = '2' returning j['a']
--# describe
insert into jdoc (id, j['a'], j['b'][2]) values (1, '1', '2')
--# describe
insert into jdoc (j['a']) values (default)
--# describe
insert into jdoc (j['a']) select '1'
--# describe
insert into jdoc (j[0]) select j from jdoc
--# describe
insert into jdoc (id) values (1) on conflict do nothing returning j['a']
--# describe
select '$.a'::jsonpath, null::jsonpath[], array['$'::jsonpath, '$.b'], $1::jsonpath
--# describe
select '$'::jsonpath = '$'
--# describe
select '$'::jsonpath < '$'::jsonpath
--# describe
select '{$}'::jsonpath[] = '{$}'::jsonpath[]
--# describe
select x from (values ('$'::jsonpath)) v(x) order by x
--# describe
select distinct x from (values ('$'::jsonpath)) v(x)
--# describe
select count(distinct x), min(x) from (values ('$'::jsonpath)) v(x)
--# describe
select '1'::json::jsonpath
--# describe
select '$'::jsonpath::json
--# describe
select 'x'::text::jsonpath, '$'::jsonpath::text, '$'::jsonpath::varchar(3)
--# describe
select '$'::jsonpath || 'a', 'a'::text || '$'::jsonpath
--# describe
select length('$'::jsonpath)
--# describe
select coalesce('$'::jsonpath, '$.a'), case when true then '$' else '$.b'::jsonpath end
--# describe
select * from json_each('{}')
--# describe
select * from jsonb_each_text(null) with ordinality
--# describe
select v, v.value from jsonb_array_elements('[]') v
--# describe
select v.* from json_array_elements_text('[]') as v
--# describe
select jsonb_array_elements(j), json_object_keys(t) from jdoc
--# describe
select id, (select x from json_object_keys(t) x) from jdoc
--# describe
select id, x.value, y from jdoc, jsonb_each(j) x, jsonb_array_elements(x.value) y
--# describe
select (select v from (select 1) w) from jsonb_array_elements('[]') v
--# describe
select * from json_to_record('{}') as x(a int, b varchar(3), c numeric(4,1)[], d int[][], "E f" jsonb)
--# describe
select x.b, y.* from jsonb_to_recordset('[]') as x(a int, b text), rows from (json_to_recordset('[]') as (a date, c bit(3))) with ordinality as y(p, q)
--# describe
select x.* from json_to_record($1) x(a char, b time(3), c interval)
--# describe
select a.x, b.x from rows from (json_to_record('{}') as (x int), generate_series(1, 2)) a, jsonb_to_record('{}') b(x text)
--# describe
select 1 from rows from (json_to_record('{}') as (c0 int, c1 int, c2 int, c3 int, c4 int, c5 int, c6 int, c7 int, c8 int, c9 int, c10 int, c11 int, c12 int, c13 int, c14 int, c15 int, c16 int, c17 int, c18 int, c19 int, c20 int, c21 int, c22 int, c23 int, c24 int, c25 int, c26 int, c27 int, c28 int, c29 int, c30 int, c31 int, c32 int, c33 int, c34 int, c35 int, c36 int, c37 int, c38 int, c39 int, c40 int, c41 int, c42 int, c43 int, c44 int, c45 int, c46 int, c47 int, c48 int, c49 int, c50 int, c51 int, c52 int, c53 int, c54 int, c55 int, c56 int, c57 int, c58 int, c59 int, c60 int, c61 int, c62 int, c63 int, c64 int, c65 int, c66 int, c67 int, c68 int, c69 int, c70 int, c71 int, c72 int, c73 int, c74 int, c75 int, c76 int, c77 int, c78 int, c79 int, c80 int, c81 int, c82 int, c83 int, c84 int, c85 int, c86 int, c87 int, c88 int, c89 int, c90 int, c91 int, c92 int, c93 int, c94 int, c95 int, c96 int, c97 int, c98 int, c99 int, c100 int, c101 int, c102 int, c103 int, c104 int, c105 int, c106 int, c107 int, c108 int, c109 int, c110 int, c111 int, c112 int, c113 int, c114 int, c115 int, c116 int, c117 int, c118 int, c119 int, c120 int, c121 int, c122 int, c123 int, c124 int, c125 int, c126 int, c127 int, c128 int, c129 int, c130 int, c131 int, c132 int, c133 int, c134 int, c135 int, c136 int, c137 int, c138 int, c139 int, c140 int, c141 int, c142 int, c143 int, c144 int, c145 int, c146 int, c147 int, c148 int, c149 int, c150 int, c151 int, c152 int, c153 int, c154 int, c155 int, c156 int, c157 int, c158 int, c159 int, c160 int, c161 int, c162 int, c163 int, c164 int, c165 int, c166 int, c167 int, c168 int, c169 int, c170 int, c171 int, c172 int, c173 int, c174 int, c175 int, c176 int, c177 int, c178 int, c179 int, c180 int, c181 int, c182 int, c183 int, c184 int, c185 int, c186 int, c187 int, c188 int, c189 int, c190 int, c191 int, c192 int, c193 int, c194 int, c195 int, c196 int, c197 int, c198 int, c199 int, c200 int, c201 int, c202 int, c203 int, c204 int, c205 int, c206 int, c207 int, c208 int, c209 int, c210 int, c211 int, c212 int, c213 int, c214 int, c215 int, c216 int, c217 int, c218 int, c219 int, c220 int, c221 int, c222 int, c223 int, c224 int, c225 int, c226 int, c227 int, c228 int, c229 int, c230 int, c231 int, c232 int, c233 int, c234 int, c235 int, c236 int, c237 int, c238 int, c239 int, c240 int, c241 int, c242 int, c243 int, c244 int, c245 int, c246 int, c247 int, c248 int, c249 int, c250 int, c251 int, c252 int, c253 int, c254 int, c255 int, c256 int, c257 int, c258 int, c259 int, c260 int, c261 int, c262 int, c263 int, c264 int, c265 int, c266 int, c267 int, c268 int, c269 int, c270 int, c271 int, c272 int, c273 int, c274 int, c275 int, c276 int, c277 int, c278 int, c279 int, c280 int, c281 int, c282 int, c283 int, c284 int, c285 int, c286 int, c287 int, c288 int, c289 int, c290 int, c291 int, c292 int, c293 int, c294 int, c295 int, c296 int, c297 int, c298 int, c299 int, c300 int, c301 int, c302 int, c303 int, c304 int, c305 int, c306 int, c307 int, c308 int, c309 int, c310 int, c311 int, c312 int, c313 int, c314 int, c315 int, c316 int, c317 int, c318 int, c319 int, c320 int, c321 int, c322 int, c323 int, c324 int, c325 int, c326 int, c327 int, c328 int, c329 int, c330 int, c331 int, c332 int, c333 int, c334 int, c335 int, c336 int, c337 int, c338 int, c339 int, c340 int, c341 int, c342 int, c343 int, c344 int, c345 int, c346 int, c347 int, c348 int, c349 int, c350 int, c351 int, c352 int, c353 int, c354 int, c355 int, c356 int, c357 int, c358 int, c359 int, c360 int, c361 int, c362 int, c363 int, c364 int, c365 int, c366 int, c367 int, c368 int, c369 int, c370 int, c371 int, c372 int, c373 int, c374 int, c375 int, c376 int, c377 int, c378 int, c379 int, c380 int, c381 int, c382 int, c383 int, c384 int, c385 int, c386 int, c387 int, c388 int, c389 int, c390 int, c391 int, c392 int, c393 int, c394 int, c395 int, c396 int, c397 int, c398 int, c399 int, c400 int, c401 int, c402 int, c403 int, c404 int, c405 int, c406 int, c407 int, c408 int, c409 int, c410 int, c411 int, c412 int, c413 int, c414 int, c415 int, c416 int, c417 int, c418 int, c419 int, c420 int, c421 int, c422 int, c423 int, c424 int, c425 int, c426 int, c427 int, c428 int, c429 int, c430 int, c431 int, c432 int, c433 int, c434 int, c435 int, c436 int, c437 int, c438 int, c439 int, c440 int, c441 int, c442 int, c443 int, c444 int, c445 int, c446 int, c447 int, c448 int, c449 int, c450 int, c451 int, c452 int, c453 int, c454 int, c455 int, c456 int, c457 int, c458 int, c459 int, c460 int, c461 int, c462 int, c463 int, c464 int, c465 int, c466 int, c467 int, c468 int, c469 int, c470 int, c471 int, c472 int, c473 int, c474 int, c475 int, c476 int, c477 int, c478 int, c479 int, c480 int, c481 int, c482 int, c483 int, c484 int, c485 int, c486 int, c487 int, c488 int, c489 int, c490 int, c491 int, c492 int, c493 int, c494 int, c495 int, c496 int, c497 int, c498 int, c499 int, c500 int, c501 int, c502 int, c503 int, c504 int, c505 int, c506 int, c507 int, c508 int, c509 int, c510 int, c511 int, c512 int, c513 int, c514 int, c515 int, c516 int, c517 int, c518 int, c519 int, c520 int, c521 int, c522 int, c523 int, c524 int, c525 int, c526 int, c527 int, c528 int, c529 int, c530 int, c531 int, c532 int, c533 int, c534 int, c535 int, c536 int, c537 int, c538 int, c539 int, c540 int, c541 int, c542 int, c543 int, c544 int, c545 int, c546 int, c547 int, c548 int, c549 int, c550 int, c551 int, c552 int, c553 int, c554 int, c555 int, c556 int, c557 int, c558 int, c559 int, c560 int, c561 int, c562 int, c563 int, c564 int, c565 int, c566 int, c567 int, c568 int, c569 int, c570 int, c571 int, c572 int, c573 int, c574 int, c575 int, c576 int, c577 int, c578 int, c579 int, c580 int, c581 int, c582 int, c583 int, c584 int, c585 int, c586 int, c587 int, c588 int, c589 int, c590 int, c591 int, c592 int, c593 int, c594 int, c595 int, c596 int, c597 int, c598 int, c599 int, c600 int, c601 int, c602 int, c603 int, c604 int, c605 int, c606 int, c607 int, c608 int, c609 int, c610 int, c611 int, c612 int, c613 int, c614 int, c615 int, c616 int, c617 int, c618 int, c619 int, c620 int, c621 int, c622 int, c623 int, c624 int, c625 int, c626 int, c627 int, c628 int, c629 int, c630 int, c631 int, c632 int, c633 int, c634 int, c635 int, c636 int, c637 int, c638 int, c639 int, c640 int, c641 int, c642 int, c643 int, c644 int, c645 int, c646 int, c647 int, c648 int, c649 int, c650 int, c651 int, c652 int, c653 int, c654 int, c655 int, c656 int, c657 int, c658 int, c659 int, c660 int, c661 int, c662 int, c663 int, c664 int, c665 int, c666 int, c667 int, c668 int, c669 int, c670 int, c671 int, c672 int, c673 int, c674 int, c675 int, c676 int, c677 int, c678 int, c679 int, c680 int, c681 int, c682 int, c683 int, c684 int, c685 int, c686 int, c687 int, c688 int, c689 int, c690 int, c691 int, c692 int, c693 int, c694 int, c695 int, c696 int, c697 int, c698 int, c699 int, c700 int, c701 int, c702 int, c703 int, c704 int, c705 int, c706 int, c707 int, c708 int, c709 int, c710 int, c711 int, c712 int, c713 int, c714 int, c715 int, c716 int, c717 int, c718 int, c719 int, c720 int, c721 int, c722 int, c723 int, c724 int, c725 int, c726 int, c727 int, c728 int, c729 int, c730 int, c731 int, c732 int, c733 int, c734 int, c735 int, c736 int, c737 int, c738 int, c739 int, c740 int, c741 int, c742 int, c743 int, c744 int, c745 int, c746 int, c747 int, c748 int, c749 int, c750 int, c751 int, c752 int, c753 int, c754 int, c755 int, c756 int, c757 int, c758 int, c759 int, c760 int, c761 int, c762 int, c763 int, c764 int, c765 int, c766 int, c767 int, c768 int, c769 int, c770 int, c771 int, c772 int, c773 int, c774 int, c775 int, c776 int, c777 int, c778 int, c779 int, c780 int, c781 int, c782 int, c783 int, c784 int, c785 int, c786 int, c787 int, c788 int, c789 int, c790 int, c791 int, c792 int, c793 int, c794 int, c795 int, c796 int, c797 int, c798 int, c799 int, c800 int, c801 int, c802 int, c803 int, c804 int, c805 int, c806 int, c807 int, c808 int, c809 int, c810 int, c811 int, c812 int, c813 int, c814 int, c815 int, c816 int, c817 int, c818 int, c819 int, c820 int, c821 int, c822 int, c823 int, c824 int, c825 int, c826 int, c827 int, c828 int, c829 int, c830 int, c831 int, c832 int, c833 int, c834 int, c835 int, c836 int, c837 int, c838 int, c839 int, c840 int, c841 int, c842 int, c843 int, c844 int, c845 int, c846 int, c847 int, c848 int, c849 int, c850 int, c851 int, c852 int, c853 int, c854 int, c855 int, c856 int, c857 int, c858 int, c859 int, c860 int, c861 int, c862 int, c863 int, c864 int, c865 int, c866 int, c867 int, c868 int, c869 int, c870 int, c871 int, c872 int, c873 int, c874 int, c875 int, c876 int, c877 int, c878 int, c879 int, c880 int, c881 int, c882 int, c883 int, c884 int, c885 int, c886 int, c887 int, c888 int, c889 int, c890 int, c891 int, c892 int, c893 int, c894 int, c895 int, c896 int, c897 int, c898 int, c899 int, c900 int, c901 int, c902 int, c903 int, c904 int, c905 int, c906 int, c907 int, c908 int, c909 int, c910 int, c911 int, c912 int, c913 int, c914 int, c915 int, c916 int, c917 int, c918 int, c919 int, c920 int, c921 int, c922 int, c923 int, c924 int, c925 int, c926 int, c927 int, c928 int, c929 int, c930 int, c931 int, c932 int, c933 int, c934 int, c935 int, c936 int, c937 int, c938 int, c939 int, c940 int, c941 int, c942 int, c943 int, c944 int, c945 int, c946 int, c947 int, c948 int, c949 int, c950 int, c951 int, c952 int, c953 int, c954 int, c955 int, c956 int, c957 int, c958 int, c959 int, c960 int, c961 int, c962 int, c963 int, c964 int, c965 int, c966 int, c967 int, c968 int, c969 int, c970 int, c971 int, c972 int, c973 int, c974 int, c975 int, c976 int, c977 int, c978 int, c979 int, c980 int, c981 int, c982 int, c983 int, c984 int, c985 int, c986 int, c987 int, c988 int, c989 int, c990 int, c991 int, c992 int, c993 int, c994 int, c995 int, c996 int, c997 int, c998 int, c999 int, c1000 int, c1001 int, c1002 int, c1003 int, c1004 int, c1005 int, c1006 int, c1007 int, c1008 int, c1009 int, c1010 int, c1011 int, c1012 int, c1013 int, c1014 int, c1015 int, c1016 int, c1017 int, c1018 int, c1019 int, c1020 int, c1021 int, c1022 int, c1023 int, c1024 int, c1025 int, c1026 int, c1027 int, c1028 int, c1029 int, c1030 int, c1031 int, c1032 int, c1033 int, c1034 int, c1035 int, c1036 int, c1037 int, c1038 int, c1039 int, c1040 int, c1041 int, c1042 int, c1043 int, c1044 int, c1045 int, c1046 int, c1047 int, c1048 int, c1049 int, c1050 int, c1051 int, c1052 int, c1053 int, c1054 int, c1055 int, c1056 int, c1057 int, c1058 int, c1059 int, c1060 int, c1061 int, c1062 int, c1063 int, c1064 int, c1065 int, c1066 int, c1067 int, c1068 int, c1069 int, c1070 int, c1071 int, c1072 int, c1073 int, c1074 int, c1075 int, c1076 int, c1077 int, c1078 int, c1079 int, c1080 int, c1081 int, c1082 int, c1083 int, c1084 int, c1085 int, c1086 int, c1087 int, c1088 int, c1089 int, c1090 int, c1091 int, c1092 int, c1093 int, c1094 int, c1095 int, c1096 int, c1097 int, c1098 int, c1099 int, c1100 int, c1101 int, c1102 int, c1103 int, c1104 int, c1105 int, c1106 int, c1107 int, c1108 int, c1109 int, c1110 int, c1111 int, c1112 int, c1113 int, c1114 int, c1115 int, c1116 int, c1117 int, c1118 int, c1119 int, c1120 int, c1121 int, c1122 int, c1123 int, c1124 int, c1125 int, c1126 int, c1127 int, c1128 int, c1129 int, c1130 int, c1131 int, c1132 int, c1133 int, c1134 int, c1135 int, c1136 int, c1137 int, c1138 int, c1139 int, c1140 int, c1141 int, c1142 int, c1143 int, c1144 int, c1145 int, c1146 int, c1147 int, c1148 int, c1149 int, c1150 int, c1151 int, c1152 int, c1153 int, c1154 int, c1155 int, c1156 int, c1157 int, c1158 int, c1159 int, c1160 int, c1161 int, c1162 int, c1163 int, c1164 int, c1165 int, c1166 int, c1167 int, c1168 int, c1169 int, c1170 int, c1171 int, c1172 int, c1173 int, c1174 int, c1175 int, c1176 int, c1177 int, c1178 int, c1179 int, c1180 int, c1181 int, c1182 int, c1183 int, c1184 int, c1185 int, c1186 int, c1187 int, c1188 int, c1189 int, c1190 int, c1191 int, c1192 int, c1193 int, c1194 int, c1195 int, c1196 int, c1197 int, c1198 int, c1199 int, c1200 int, c1201 int, c1202 int, c1203 int, c1204 int, c1205 int, c1206 int, c1207 int, c1208 int, c1209 int, c1210 int, c1211 int, c1212 int, c1213 int, c1214 int, c1215 int, c1216 int, c1217 int, c1218 int, c1219 int, c1220 int, c1221 int, c1222 int, c1223 int, c1224 int, c1225 int, c1226 int, c1227 int, c1228 int, c1229 int, c1230 int, c1231 int, c1232 int, c1233 int, c1234 int, c1235 int, c1236 int, c1237 int, c1238 int, c1239 int, c1240 int, c1241 int, c1242 int, c1243 int, c1244 int, c1245 int, c1246 int, c1247 int, c1248 int, c1249 int, c1250 int, c1251 int, c1252 int, c1253 int, c1254 int, c1255 int, c1256 int, c1257 int, c1258 int, c1259 int, c1260 int, c1261 int, c1262 int, c1263 int, c1264 int, c1265 int, c1266 int, c1267 int, c1268 int, c1269 int, c1270 int, c1271 int, c1272 int, c1273 int, c1274 int, c1275 int, c1276 int, c1277 int, c1278 int, c1279 int, c1280 int, c1281 int, c1282 int, c1283 int, c1284 int, c1285 int, c1286 int, c1287 int, c1288 int, c1289 int, c1290 int, c1291 int, c1292 int, c1293 int, c1294 int, c1295 int, c1296 int, c1297 int, c1298 int, c1299 int, c1300 int, c1301 int, c1302 int, c1303 int, c1304 int, c1305 int, c1306 int, c1307 int, c1308 int, c1309 int, c1310 int, c1311 int, c1312 int, c1313 int, c1314 int, c1315 int, c1316 int, c1317 int, c1318 int, c1319 int, c1320 int, c1321 int, c1322 int, c1323 int, c1324 int, c1325 int, c1326 int, c1327 int, c1328 int, c1329 int, c1330 int, c1331 int, c1332 int, c1333 int, c1334 int, c1335 int, c1336 int, c1337 int, c1338 int, c1339 int, c1340 int, c1341 int, c1342 int, c1343 int, c1344 int, c1345 int, c1346 int, c1347 int, c1348 int, c1349 int, c1350 int, c1351 int, c1352 int, c1353 int, c1354 int, c1355 int, c1356 int, c1357 int, c1358 int, c1359 int, c1360 int, c1361 int, c1362 int, c1363 int, c1364 int, c1365 int, c1366 int, c1367 int, c1368 int, c1369 int, c1370 int, c1371 int, c1372 int, c1373 int, c1374 int, c1375 int, c1376 int, c1377 int, c1378 int, c1379 int, c1380 int, c1381 int, c1382 int, c1383 int, c1384 int, c1385 int, c1386 int, c1387 int, c1388 int, c1389 int, c1390 int, c1391 int, c1392 int, c1393 int, c1394 int, c1395 int, c1396 int, c1397 int, c1398 int, c1399 int, c1400 int, c1401 int, c1402 int, c1403 int, c1404 int, c1405 int, c1406 int, c1407 int, c1408 int, c1409 int, c1410 int, c1411 int, c1412 int, c1413 int, c1414 int, c1415 int, c1416 int, c1417 int, c1418 int, c1419 int, c1420 int, c1421 int, c1422 int, c1423 int, c1424 int, c1425 int, c1426 int, c1427 int, c1428 int, c1429 int, c1430 int, c1431 int, c1432 int, c1433 int, c1434 int, c1435 int, c1436 int, c1437 int, c1438 int, c1439 int, c1440 int, c1441 int, c1442 int, c1443 int, c1444 int, c1445 int, c1446 int, c1447 int, c1448 int, c1449 int, c1450 int, c1451 int, c1452 int, c1453 int, c1454 int, c1455 int, c1456 int, c1457 int, c1458 int, c1459 int, c1460 int, c1461 int, c1462 int, c1463 int, c1464 int, c1465 int, c1466 int, c1467 int, c1468 int, c1469 int, c1470 int, c1471 int, c1472 int, c1473 int, c1474 int, c1475 int, c1476 int, c1477 int, c1478 int, c1479 int, c1480 int, c1481 int, c1482 int, c1483 int, c1484 int, c1485 int, c1486 int, c1487 int, c1488 int, c1489 int, c1490 int, c1491 int, c1492 int, c1493 int, c1494 int, c1495 int, c1496 int, c1497 int, c1498 int, c1499 int, c1500 int, c1501 int, c1502 int, c1503 int, c1504 int, c1505 int, c1506 int, c1507 int, c1508 int, c1509 int, c1510 int, c1511 int, c1512 int, c1513 int, c1514 int, c1515 int, c1516 int, c1517 int, c1518 int, c1519 int, c1520 int, c1521 int, c1522 int, c1523 int, c1524 int, c1525 int, c1526 int, c1527 int, c1528 int, c1529 int, c1530 int, c1531 int, c1532 int, c1533 int, c1534 int, c1535 int, c1536 int, c1537 int, c1538 int, c1539 int, c1540 int, c1541 int, c1542 int, c1543 int, c1544 int, c1545 int, c1546 int, c1547 int, c1548 int, c1549 int, c1550 int, c1551 int, c1552 int, c1553 int, c1554 int, c1555 int, c1556 int, c1557 int, c1558 int, c1559 int, c1560 int, c1561 int, c1562 int, c1563 int, c1564 int, c1565 int, c1566 int, c1567 int, c1568 int, c1569 int, c1570 int, c1571 int, c1572 int, c1573 int, c1574 int, c1575 int, c1576 int, c1577 int, c1578 int, c1579 int, c1580 int, c1581 int, c1582 int, c1583 int, c1584 int, c1585 int, c1586 int, c1587 int, c1588 int, c1589 int, c1590 int, c1591 int, c1592 int, c1593 int, c1594 int, c1595 int, c1596 int, c1597 int, c1598 int, c1599 int), json_to_record('{}') as (d0 int, d1 int, d2 int, d3 int, d4 int, d5 int, d6 int, d7 int, d8 int, d9 int, d10 int, d11 int, d12 int, d13 int, d14 int, d15 int, d16 int, d17 int, d18 int, d19 int, d20 int, d21 int, d22 int, d23 int, d24 int, d25 int, d26 int, d27 int, d28 int, d29 int, d30 int, d31 int, d32 int, d33 int, d34 int, d35 int, d36 int, d37 int, d38 int, d39 int, d40 int, d41 int, d42 int, d43 int, d44 int, d45 int, d46 int, d47 int, d48 int, d49 int, d50 int, d51 int, d52 int, d53 int, d54 int, d55 int, d56 int, d57 int, d58 int, d59 int, d60 int, d61 int, d62 int, d63 int)) x
--# describe
select a, b from t union select x, y from u
--# describe
select a as p, b as q from t union all select x, y from u order by q, 1
--# describe
select a from t union select e from t union select c from t
--# describe
select 1 union select 2.5
--# describe
select 1.5::numeric(4,1) union all select 2.5::numeric(4,1)
--# describe
select 1.5::numeric(4,1) union all select 2.5::numeric(5,1)
--# describe
select g from t union select g from t
--# describe
select g from t union select s from v
--# describe
select g from t union select b from t
--# describe
select null union select 1
--# describe
select null union select null
--# describe
select null union all select null union all select 1
--# describe
select 1 union all select null union all select null
--# describe
select '1' union select 2
--# describe
select 'x' union select k from t
--# describe
select $1 union select 1
--# describe
select a from t union select $1
--# describe
select $1 union all select $2
--# describe
select $1 union select $1 union select 2.5
--# describe
select (select a from t union select 1 limit 1)
--# describe
select a from t where a in (select x from u union select a from w)
--# describe
select a from t where exists (select 1 union select 2)
--# describe
select a from t where a in (select x from u where x = t.a union select a from w where a = t.a)
--# describe
select * from (select a, b from t union all select x, y from u) s where a = $1
--# describe
select * from (select 1 a union select 2) s (z)
--# describe
select * from t union select * from t
--# describe
select a, a from t union select x, x from u order by 1
--# describe
(select a from t order by b limit 1) union (select x from u order by y limit 1) order by 1 limit 1
--# describe
(select a from t union all select x from u limit 1) union select 3
--# describe
select a from t union all (select x from u union select a from w)
--# describe
select a from t union all select x from u union select a from w
--# describe
select a from t intersect select x from u
--# describe
select a from t except select x from u
--# describe
select a from t intersect all select e from t
--# describe
select a from t except all select z from u
--# describe
select a from t union select x from u intersect select a from w
--# describe
(select a from t union select x from u) intersect select a from w
--# describe
select a from t except select x from u except select a from w
--# describe
values (1, 'a') union values (2, 'b')
--# describe
values (1, 'a') union all select a, b from t order by column1
--# describe
select 1 union values (2)
--# describe
select a from t union select x from u order by a offset 1
--# describe
select a from t union select x from u limit $1
--# describe
select distinct 'a' union select null
--# describe
select 'a' group by 1 union select null
--# describe
select date '2024-01-01' union select '2024-01-02'
--# describe
select a from t union select x from u order by a desc nulls last
--# describe
insert into w (a, b) select a, b from t union select x, y from u
--# describe
insert into w (a, b) select 1, 'x' union all select 2, 'y'
--# describe
insert into w (a, b) select a, b from t union select x, y from u returning *
--# describe
select count(*) from (select a from t union all select x from u) s
--# describe
select array(select a from t union select 1)
--# describe
select a from t union select a from s2.t
--# describe
select k from t union select 'x'::varchar
--# describe
select array[1] union select '{2}'
--# describe
select a from t union select x from u union select (select max(a) from w)
--# describe
select max(a) from t union select x from u group by x having count(*) > 1
--# describe
select row_number() over () from t union select 1
--# describe
select union select
--# describe
select from t union all select from u
--# describe
select from t intersect select from u
--# describe
select v::varchar, n::numeric from (select 'x'::varchar(5) v, 1::numeric(6, 2) n) s
--# describe
with x as (select a, b, c from t) select * from x
--# describe
with x(p, q) as (select a, c from t) select * from x
--# describe
with x(p) as (select a, c from t) select x.*, x.p as again from x
--# describe
with x as (select 'a' as lit, null as n) select * from x
--# describe
with x as (select $1 as p) select p from x
--# describe
with x as (select $1::int as p) select p + $2 from x
--# describe
with x as (select a from t where b = $1) select * from x where a = $2
--# describe
with recursive x(n) as (select 1 union all select n + 1 from x where n < $1) select n from x
--# describe
with recursive x(n, m) as (select 1, 'a' union all select n + 1, m from x) select * from x
--# describe
with recursive x as (select g, c from t union select g, c from x) select * from x
--# describe
with recursive x(n) as (select $1 union all select n || 'x' from x) select n from x
--# describe
with recursive x(n) as (select 1 union all select $1 from x) select n from x
--# describe
with x as (select a from t) insert into v (id, a) select a, a from x returning *
--# describe
with x as (select a from t) update t set b = 'q' where a in (select a from x) returning a, (select max(a) from x) as m
--# describe
with x as (select a from t) delete from t using x where t.a = x.a returning t.a, x.a
--# describe
with x as (select a from t) delete from t where a = (select min(a) from x) returning b
--# describe
with x as (select a as id from t) select x.id, y.id from x join x y using (id)
--# describe
with x as (select a from t) select x.a as "A b" from x group by x.a having count(*) > $1
--# describe
with x as (select 1 as a) select * from (with y as (select a, 'b'::char(5) as k from x) select * from y) s
--# describe
with x as (values (1, 'a'::varchar(3)), (2, 'b')) select * from x
--# describe
with x as (select 1 as a), y as (select a, 2.5 as b from x) select y.*, x.* from y, x
--# describe
select 'a'::tsvector, 'a'::tsquery, 'a'::tsvector || 'b', 'a'::tsquery && 'b', !! 'a'::tsquery, 'a'::tsquery <-> 'b'
--# describe
select c @@ 'x', c @@ 'x'::tsquery, 'x'::tsvector @@ c::tsquery, 'x' @@ 'x', c::varchar @@ c from t
--# describe
select to_tsvector(c), to_tsvector('simple', c), to_tsquery(c), websearch_to_tsquery('english', c) from t
--# describe
select $1 @@ $2, to_tsvector($3), to_tsvector('english', $4), $5::tsvector @@ $6
--# describe
select ts_rank(to_tsvector(c), $1), ts_rank_cd($2, to_tsvector(c), $3, $4) from t
--# describe
select length(to_tsvector(c)), strip(to_tsvector(c)), setweight(to_tsvector(c), 'A'), ts_delete(to_tsvector(c), 'x'), ts_filter(to_tsvector(c), '{a}') from t
--# describe
select array['a'::tsvector, 'b'], array_agg(c::tsquery), tsvector_to_array('a') from t
--# describe
select case when a = 1 then 'x'::tsvector else 'y' end, coalesce(null, 'a'::tsquery) from t
--# describe
select 'a'::tsvector union select c::tsvector from t
--# describe
select get_current_ts_config(), numnode($1), querytree($2)
--# describe
select ts_headline(c, 'x'), ts_headline('english', c, to_tsquery('x'), 'MaxWords=3'), ts_headline('{}'::json, 'x'), ts_headline('simple', '{}'::jsonb, $1, $2) from t
--# describe
select ts_rewrite('a', 'b', 'c'), ts_rewrite($1, 'b', $2), ts_lexize('english_stem', c), ts_lexize($3, $4) from t
--# describe
select * from ts_parse('default', $1), ts_token_type('default')
--# describe
select * from ts_debug('english', $1) d, ts_debug($2), ts_token_type(3722), ts_parse(3722, 'a')
--# describe
select * from unnest('a:1'::tsvector)
--# describe
select * from unnest(array[1], 'a:1'::tsvector, '{x}'::text[]) with ordinality
--# describe
select (d).token, d.lexemes[1] from ts_debug('simple', 'a b') as d
--# describe
select w.* from t, ts_parse('default', t.c) as w(n, word)
--# describe
select row_number() over (), rank() over (), dense_rank() over (), percent_rank() over (), cume_dist() over (), ntile(2) over () from t
--# describe
select lag(v) over (), lead(v, 1) over (), lag(v, 1, 'x') over (), first_value(v) over (), last_value(d) over (), nth_value(d, 1) over () from s, t
--# describe
select sum(a) over w, avg(a) over w, min(v) over w as m from t, s window w as (order by a)
--# describe
select a, sum(a) over (order by a range between $1 preceding and $2 following) from t
--# describe
select a, count(*) over (order by a rows between $1 preceding and $2 following), count(*) over (order by g range $3 preceding) from t
--# describe
select count(*) over (order by a groups $1 preceding) from t
--# describe
select ntile($1) over (), lag(a, $2, $3) over (), nth_value(c, $4) over () from t
--# describe
select lag($1::text) over () from t
--# describe
select * from (select a, rank() over (order by b) from t) s
--# describe
select pg_catalog.row_number() over (), pg_catalog.sum(a) over () from t
--# describe
select count(*) over (order by h range 5 preceding), count(*) over (order by e range 5 preceding), count(*) over (order by d range '5' preceding) from t
--# describe
select row_number() over (order by $1) from t
--# describe
update t set b = u.x::text from u where t.a = u.x returning *
--# describe
update t set b = u.x::text from u where t.a = u.x returning t.*
--# describe
update t set b = $1 from u where t.a = u.x and u.y = $2 returning u.y, $3::int
--# describe
update t q set b = 'x' from u, u v where q.a = u.x returning q.a, u.x, v.x as other, u.y || q.b
--# describe
delete from t using u where t.a = u.x returning *
--# describe
delete from t using u, (values (1, 'x')) v(n, m) where t.a = u.x returning v.*, u.y
--# describe
delete from t using u where t.a = $1 and u.x = $2
--# describe
select * from t, (select t.a) l
--# describe
select * from t right join lateral (select t.a) l on true
--# describe
select * from t full join lateral (select t.a as q) l on true
--# describe
select * from t left join lateral (select w.a) l on true, w
--# describe
select * from lateral (select w.a) l, w
--# describe
select (a, b) in (select x from u) from t
--# describe
select (a, b) in (select x, y, z from u) from t
--# describe
select a in (select x, y from u) from t
--# describe
select (a, b) = all (select x from u) from t
--# describe
select (a, b) in (select x, z from u) from t
--# describe
select (a, h) in (select x, y from u) from t
--# describe
select (a, b) || any (select x, y from u) from t
--# describe
select a + any (select x from u) from t
--# describe
select a > all (select y from u) from t
--# describe
select b, (select max(x) from u where u.x = t.a) from t group by b
--# describe
select b, (select max(x) from u where u.x = length(t.b)) from t group by length(b)
--# describe
select b, a in (select x from u) from t group by b
--# describe
select sum(a) in (select x from u where x = t.a) from t
--# describe
select * from t x, lateral (select x.a, zz from u) l
--# describe
select * from t x cross join (t x2 cross join lateral (select x.nope) l)
--# describe
select * from w x cross join (t x cross join lateral (select x.a) l)
--# describe
select a from t, lateral (select a from w) l
--# describe
select l.* from t, lateral (select t2.* from t t2) l, lateral (select nope.* from t) m
--# describe
select exists (select * from u where u.q = t.a) from t
--# describe
select 1 where (select 1, 2)
--# describe
select (select 1, 2)
--# describe
select array(select a, b from t)
--# describe
select t.a from t group by t.a having exists (select 1 from u where u.x > max(t.e))
--# describe
select t.a from t where exists (select 1 from u where u.x > max(t.e))
--# describe
select t.a from t where exists (select 1 from u where max(u.x) > t.a)
--# describe
select a from t where exists (select 1 from u where sum(nope) > 2)
--# describe
select a from t where sum(nope) > 2
--# describe
select a from t join u on max(t.nope) = 1
--# describe
insert into u values ($1, $2, $3) on conflict (x, y) do update set z = excluded.z + $4 where u.z < $5 returning *
--# describe
insert into u values ($1, $2) on conflict (y, x) do nothing returning x + $3
--# describe
insert into u (x, y) values (1, 'a') on conflict on constraint u_pkey do update set z = $1, y = excluded.y || $2
--# describe
insert into u select a, b from t where a = $1 on conflict (x, y) do update set (z, y) = (default, 'q')
--# describe
insert into u (x, y) values (1, 'a') on conflict (x, y) where z > $1 do nothing
--# describe
select distinct on (b) b, a from t order by b, a
--# describe
select distinct on (a, b) c, d as k from t order by b, a, f desc
--# describe
select distinct on (2) a, b || 'x' as bx from t
--# describe
select distinct on ('x') 'x', null from t
--# describe
select distinct on (j) id from jdoc
--# describe
select distinct on (t) id from jdoc
--# describe
select distinct on (t, id) id from jdoc order by id
--# describe
select distinct on (3) a from t
--# describe
select distinct on (sum(a)) b from t group by b
--# describe
select distinct on (zz) a from t
--# describe
select distinct on (b, generate_series(1, 2)) a from t
--# describe
select a from t order by 'x'
--# describe
select a from t order by null
--# describe
select a from t group by 1.5
--# describe
select a from t order by 'x'::text, true, -1
--# describe
select a from t union select x from u order by 'x'
--# describe
select a from t order by b using ~<~
--# describe
select a from t order by b using operator(pg_catalog.>) nulls last
--# describe
select a from t order by b using =
--# describe
select id from jdoc order by t using <
--# describe
select distinct on (a, c) a, b, c from t order by c, a, b, c desc
--# describe
select distinct on (a, c) a, b, c from t order by c, a, b, c
--# describe
with recursive w1 as (select case (select n from w2) when 1 then 2 end x), w2 as (select 1 n) select x from w1
--# describe
with recursive w1 as (select case when true then (select n from w2) end x), w2 as (select 1 n) select x from w1
--# describe
with recursive w1 as (select case when (select n from w2) = 1 then 3 end x), w2 as (select 1 n) select x from w1
--# describe
with recursive w1 as (select case when false then 1 else (select n from w2) end x), w2 as (select 1 n) select x from w1
--# describe
with recursive w1 as (select a from t where a in (3, (select n from w2))), w2 as (select 1 n) select a from w1
--# describe
with recursive w1 as (select a from t where a = 1 or a = (select n from w2)), w2 as (select 1 n) select a from w1
--# describe
with recursive w1 as (select a from t where not a = (select n from w2)), w2 as (select 1 n) select a from w1
--# describe
with recursive w1 as (select x from generate_series(1, (select n from w2)) x), w2 as (select 1 n) select x from w1
--# describe
with recursive w1 as (update t set b = (select n from w2) returning a), w2 as (select 'x' n) select a from w1
--# describe
with recursive w1 as (update t set b = 'x' where a = (select n from w2) returning a), w2 as (select 1 n) select a from w1
--# describe
with recursive w1 as (update t set b = 'x' from w2 where a = n returning a), w2 as (select 1 n) select a from w1
--# describe
with recursive w1 as (update t set b = 'x' returning a + (select n from w2) x), w2 as (select 1 n) select x from w1
--# describe
with recursive w1 as (delete from t using w2 where a = n returning a), w2 as (select 1 n) select a from w1
--# describe
with recursive w1 as (delete from t where a = (select n from w2) returning a), w2 as (select 1 n) select a from w1
--# describe
with recursive w1 as (insert into w select n from w2 returning a), w2 as (select 1 n) select a from w1
--# describe
with recursive w1 as (insert into t (a) values (1) on conflict (a) do update set b = (select n from w2) returning a), w2 as (select 'x' n) select a from w1
--# describe
with recursive w1 as (select a from t where (a, 1) = (1, (select n from w2))), w2 as (select 1 n) select a from w1
--# describe
with recursive w1 as (select a from t for update), w2 as (select 1 n) select a, n from w1, w2
--# describe
with recursive w1 as (select a from t for update of t), t as (select 1 n) select a from w1
--# describe
(select 1 a union select 2 offset 1) union all select 2.5
--# describe
(with q as (select 1 a) select a from q union select 2) union all select 2.5
--# describe
with q as (select b from t) select count(b) over (partition by b order by a) from t
--# describe
select 1 where exists (select * from pg_catalog.t)
--# describe
select sum(a) over (order by g range between 1 preceding and current row) from t
--# describe
select sum(a) over (order by array[a] range between 1 preceding and current row) from t
--# describe
select sum(a) over (order by a range between null preceding and current row) from t
--# describe
select sum(a) over (order by f range between 1 preceding and current row) from t
--# describe
select sum(a) over (order by c range between 1 preceding and current row) from t
--# describe
select sum(a) over (order by h range between 1 preceding and current row) from t
--# describe
select sum(a) over (order by i range between 1::int8 preceding and 2::int2 following) from t
--# describe
select sum(a) over (order by j range between '1 day' preceding and '1 day'::text following) from t
--# describe
select sum((select row_number() over ())) over () from t
--# describe
insert into t (a) select a from t t2 order by a limit null
--# describe
insert into t (a) values (1) on conflict (a) do update set b = excluded.b where t.a > excluded.a and excluded.d
--# describe
insert into t values (1) on conflict (a) do update set b = excluded.nope
--# describe
insert into t values (1) on conflict (a) do update set b = (select excluded.b from u limit 1)
--# describe
insert into v (id, a) values (1, 2) on conflict (id) do update set a = null returning id, a, s, n
--# describe
insert into v (id, a) values (1, 2) on conflict (id) do update set s = coalesce(excluded.s, v.s), n = $1 where v.a = $2
--# describe
insert into t (a) values (1) on conflict (a, b) do nothing
--# describe
insert into u (x, y) values (1, 'a') on conflict (y, x) do nothing
--# describe
insert into u (x, y) values (1, 'a') on conflict (x) do nothing
--# describe
insert into u (x, y) values (1, 'a') on conflict (x, y, x) do nothing
--# describe
insert into t (a) values (1) on conflict (a) where a > 0 do nothing
--# describe
insert into t (a) values (1) on conflict ((a + 1)) do nothing
--# describe
insert into t (a) values (1) on conflict on constraint t_pkey do update set b = 'x'
--# describe
insert into t (a) values (1) on conflict on constraint t_b do nothing
select pg_typeof($1)
--# describe
select pg_typeof($1), $1::int
--# describe
select pg_typeof($1::int), $1
--# describe
select u from u
--# describe
select u, u.*, (u).y, (u.*).z from u
--# describe
select array_agg(u), array[u] from u group by u
--# describe
select row(1, 'a', null), row() from u
--# describe
select s from (select x, y k from u) s
--# describe
select (s.r).y, s.r from (select u r from u) s
--# describe
select (s.r).* from (select u r from u) s
--# describe
select coalesce(u, null), case when x = 1 then u end, nullif(u, u) from u
--# describe
select (select u from u limit 1), array(select u from u)
--# describe
select u from u union select u from u
--# describe
select j from (t join u on a = x) j
--# describe
select row_to_json(u), json_agg(u), to_jsonb(row(1, u)) from u group by u
--# describe
select x(u) from u
--# describe
select v from (values (1, 'a')) v
--# describe
select (x, y) from u
--# describe
select column1 from u, lateral (values (u.*)) v
--# describe
select column4 from u, lateral (values (1, u.*), (2, 3, 'c', 4)) v
--# describe
select g from generate_series(1, 2) g
--# describe
select g from generate_series(1, 2) with ordinality g
--# describe
select jsonb_each('{"a": 1}'), (jsonb_each('{"a": 1}')).value
--# describe
select k from t p full join (select x as a from u) q using (a) group by p.a

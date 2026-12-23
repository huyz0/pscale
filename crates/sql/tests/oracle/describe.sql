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

create table t (a int4 primary key, b int4, c text, d numeric(10,2), e float8, f bool, g date, h int8);
create index t_b on t (b);
create table u (x int4, y text, z int4);
create index u_x on u (x);
create table s (k int2 not null, v varchar(10), w timestamp);
insert into t values
  (1, 10, 'apple', 1.50, 1.5, true, '2024-01-01', 100),
  (2, 20, 'banana', -2.25, -2.25, false, '2024-02-29', -200),
  (3, 10, '', 0.00, 0, null, '1999-12-31', 0),
  (4, null, 'Apple', null, null, true, null, 9223372036854775807),
  (5, 30, null, 99999999.99, '1e300', false, '2000-01-01', -9223372036854775808),
  (6, 20, 'cherry', 3.14, 3.14, true, '2024-01-01', 42),
  (7, -2147483648, 'date', -0.01, '-1e-300', null, '0001-01-01', 7),
  (8, 2147483647, 'apple', 1.50, 'NaN', true, '9999-12-31', null),
  (9, 20, 'banana', 2.50, 2.5, false, '2024-03-01', 100),
  (10, null, null, null, null, null, null, null);
insert into u values
  (1, 'one', 10), (2, 'two', 20), (2, 'deux', 20), (3, null, null), (null, 'none', 5),
  (11, 'eleven', 10), (6, 'six', 30), (6, 'six', 30);
insert into s values
  (1, 'a', '2024-01-01 10:00:00'), (2, 'b', '2024-01-01 10:00:00.5'), (3, null, null),
  (-32768, '', '1970-01-01 00:00:00'), (32767, 'zz', '2038-01-19 03:14:07');
--# rows
select a, b from t
--# rows ordered
select a from t order by a
--# rows ordered
select a, b from t order by b, a
--# rows ordered
select a, b from t order by b desc, a
--# rows ordered
select a, b from t order by b nulls first, a
--# rows ordered
select a, b from t order by b desc nulls last, a desc
--# rows
select * from t where b = 20
--# rows
select a from t where b > 10
--# rows
select a from t where b >= 10 and b < 30
--# rows
select a from t where b is null
--# rows
select a from t where b is not null and c is null
--# rows
select a from t where f
--# rows
select a from t where not f
--# rows
select a from t where f is not true
--# rows
select a from t where f is unknown
--# rows
select a from t where c = 'apple'
--# rows
select a from t where c <> 'apple'
--# rows
select a from t where c like 'a%'
--# rows
select a from t where c ilike 'a%'
--# rows
select a from t where c not like '%an%'
--# rows
select a from t where c = ''
--# rows
select a, c || '!' from t
--# rows
select a, b + 1, b - 1, b * 2 from t where a < 4
--# rows
select a, b / 3, b % 3 from t where a < 7
--# rows
select a, h + 1 from t where a = 4
--# rows
select a, b * 2 from t where a = 8
--# rows
select a, -b from t where a = 7
--# rows
select a, d + 1, d * 2 from t
--# rows
select a, d / 3 from t where d is not null
--# rows
select a, e * 2 from t
--# rows
select a, e / 0 from t where a = 1
--# rows
select a, b / 0 from t where a = 1
--# rows
select a, b / 0 from t where a = 100
--# rows
select 1 / 0
--# rows
select a from t where b in (10, 30)
--# rows
select a from t where b not in (10, 30)
--# rows
select a from t where b not in (10, null)
--# rows
select a from t where b in (10, null)
--# rows
select a from t where b between 10 and 20
--# rows
select a from t where b is distinct from 20
--# rows
select a from t where b is not distinct from null
--# rows
select a, case when b > 15 then 'big' when b > 5 then 'small' else 'other' end from t
--# rows
select a, case b when 10 then 'ten' when 20 then 'twenty' end from t
--# rows
select a, coalesce(c, 'none'), coalesce(b, h, 0) from t
--# rows
select a, nullif(b, 20) from t
--# rows
select a, abs(b), abs(d), abs(e) from t where a <> 7
--# rows
select a, lower(c), upper(c), length(c), octet_length(c) from t
--# rows
select a, substr(c, 2), substr(c, 2, 3) from t
--# rows
select a, floor(e), ceil(e), round(e), sqrt(abs(e)) from t where a in (1, 2, 3, 6, 9)
--# rows
select count(*) from t
--# rows
select count(b), count(c), count(*) from t
--# rows
select count(*) from t where false
--# rows
select sum(b), sum(h), sum(d), sum(e) from t where a <> 5 and a <> 8 and a <> 4
--# rows
select avg(b), avg(d), avg(e) from t where a < 4
--# rows
select min(b), max(b), min(c), max(c), min(d), max(d) from t
--# rows
select min(g), max(g) from t
--# rows
select bool_and(f), bool_or(f) from t
--# rows
select b, count(*) from t group by b
--# rows
select b, count(*), sum(h) from t group by b having count(*) > 1
--# rows ordered
select b, count(*) from t group by b order by b nulls first
--# rows
select c, count(*) from t group by c
--# rows
select count(distinct b), count(distinct c) from t
--# rows
select sum(distinct b) from t where a < 7
--# rows
select count(*) filter (where b > 10), count(*) filter (where f) from t
--# rows
select b % 2, count(*) from t where b is not null group by b % 2
--# rows
select distinct b from t
--# rows
select distinct c from t
--# rows
select distinct b, c from t
--# rows ordered
select a from t order by a limit 3
--# rows ordered
select a from t order by a limit 3 offset 2
--# rows ordered
select a from t order by a offset 8
--# rows ordered
select a from t order by a limit 0
--# rows
select a from t order by a limit -1
--# rows
select a from t order by a offset -1
--# rows ordered
select a from t order by a limit null
--# rows
select 1, 'x', null, true
--# rows
select 1 + 2, 'a' || 'b', 7 / 2, 7.0 / 2
--# rows
select * from (values (1, 'a'), (2, null), (null, 'c')) v(p, q)
--# rows
select p from (values (1), (2), (3)) v(p) where p > 1
--# rows
select x, y from u
--# rows
select a, x from t, u where a = x
--# rows
select a, x, y from t join u on a = x
--# rows
select a, x from t left join u on a = x
--# rows
select a, x from t right join u on a = x
--# rows
select a, x from t full join u on a = x
--# rows
select a, x from t cross join u where a < 3 and x < 3
--# rows
select a, x from t left join u on a = x and y <> 'two'
--# rows
select a, x from t left join u on a = x where y is null
--# rows
select t.a, u.y from t join u on t.b = u.z
--# rows
select t.a, u.y from t join u using (a) where false
--# rows
select a from t where exists (select 1 from u where x = a)
--# rows
select a from t where not exists (select 1 from u where x = a)
--# rows
select a from t where a in (select x from u)
--# rows
select a from t where a not in (select x from u)
--# rows
select a from t where a not in (select x from u where x is not null)
--# rows
select a, (select max(x) from u) from t where a < 3
--# rows
select a from t where b = (select min(z) from u)
--# rows
select a from t where b = (select z from u)
--# rows
select a, b from t where b > all (select z from u where z is not null)
--# rows
select a from t where b = any (select z from u)
--# rows
select count(*), sum(x) from t join u on a = x group by a
--# rows
select k, v, w from s
--# rows
select k + 1 from s where k < 32767
--# rows
select k + 1 from s
--# rows
select v from s where v > 'a'
--# rows
select w from s where w > '2024-01-01'
--# rows
select g from t where g > '2024-01-01'
--# rows
select g, g = '2024-01-01'::timestamp from t where a < 4
--# rows
select a, g from t where g between '2000-01-01' and '2024-12-31'
--# rows
select a, b::int8, b::text, d::int4, e::int4, c::varchar(3) from t where a in (1, 2, 3)
--# rows
select a::numeric / 3 from t where a < 3
--# rows
select '12'::int4 + 1, '3.7'::numeric::int4, ' 5 '::int2
--# rows
select 'abc'::int4
--# rows
select 2147483647 + a from t where a = 1
--# rows
select h * 2 from t where a = 4
--# rows after=t
insert into t values (11, 1, 'new', 1.5, 1.5, true, '2024-05-05', 11)
--# rows after=t
insert into t values (12, '12', 'x', 3.7, 1, false, null, null) returning a, b, d
--# rows after=t
insert into t (a, c) values (13, 'only c') returning *
--# rows after=t
insert into t values (1, 1, 'dup', 1, 1, true, null, 1)
--# rows after=t
insert into t (b) values (1)
--# rows after=t
insert into t select a + 100, b, c, d, e, f, g, h from t where b = 20 returning a
--# rows after=t
update t set b = b + 1 where a < 4 returning a, b
--# rows after=t
update t set c = upper(c), d = d * 2 where c like 'a%'
--# rows after=t
update t set a = 1 where a = 2
--# rows after=t
update t set b = null where false returning a
--# rows after=t
delete from t where b = 20 returning a, c
--# rows after=t
delete from t where a > 100
--# rows after=u
delete from u where y is null
--# rows after=s
update s set k = k + 1 where k = 32767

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
create table m (k int4 primary key, g date, h time, ht timetz, z timestamptz, iv interval);
insert into m values
  (1, '2024-03-10', '12:34:56.789', '12:34:56.789+05:30', '2024-03-10 07:30+00', '1 mon 2 days 03:04:05.6'),
  (2, '2000-01-01', '24:00', '24:00-08', '2000-01-01 00:00+00', '30 days'),
  (3, '1999-12-31', '00:00', '00:00-08', '1883-11-18 12:00+00', '-1 mon 45 days -12:00'),
  (4, 'infinity', '02:30', '08:00+00', 'infinity', 'infinity'),
  (5, '-infinity', null, '08:00:00.000001+00', '-infinity', '-infinity'),
  (6, null, '02:30', null, null, '1 mon'),
  (7, '4714-11-24 BC', '23:59:59.999999', '03:00-05', '4714-11-24 00:00+00 BC', null);
create table r (k int4 primary key, a int4[], b text[], n numeric(5,1)[], v varchar(3)[], d date[]);
insert into r values
  (1, '{1,2,3}', '{a,b}', '{1.5,2.25}', '{abc,d}', '{2024-02-29}'),
  (2, '{}', '{}', '{}', '{}', '{}'),
  (3, null, null, null, null, null),
  (4, '{3,null,1}', '{null,"NULL",""}', '{null}', '{null}', '{null,infinity}'),
  (5, '{{1,2},{3,4}}', '{{a,b},{c,d}}', '{{1,2}}', '{{a},{b}}', '{{2000-01-01,2000-01-02}}'),
  (6, '[0:2]={1,2,3}', '[-1:0]={"a b","c,d"}', '[2:2]={7}', '{abc,d}', '{2024-02-29}'),
  (7, '{1,2,3}', '{a,b}', '{1.5,2.3}', '{d,abc}', '{1999-12-31,2024-02-29}'),
  (8, '{2}', '{B}', '{99.9}', '{é}', '{0001-01-01}');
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
--# rows
select a from t where b = 10
--# rows
select a from t where b < 10
--# rows
select a from t where b >= 10
--# rows
select a from t where b <> 10
--# rows
select a from t where b = 20
--# rows
select a from t where b < 20
--# rows
select a from t where b >= 20
--# rows
select a from t where b <> 20
--# rows
select a from t where b = -1
--# rows
select a from t where b < -1
--# rows
select a from t where b >= -1
--# rows
select a from t where b <> -1
--# rows
select a from t where b = 2147483647
--# rows
select a from t where b < 2147483647
--# rows
select a from t where b >= 2147483647
--# rows
select a from t where b <> 2147483647
--# rows
select a from t where c = 'apple'
--# rows
select a from t where c < 'apple'
--# rows
select a from t where c >= 'apple'
--# rows
select a from t where c <> 'apple'
--# rows
select a from t where c = 'b'
--# rows
select a from t where c < 'b'
--# rows
select a from t where c >= 'b'
--# rows
select a from t where c <> 'b'
--# rows
select a from t where c = ''
--# rows
select a from t where c < ''
--# rows
select a from t where c >= ''
--# rows
select a from t where c <> ''
--# rows
select a from t where c = 'Apple'
--# rows
select a from t where c < 'Apple'
--# rows
select a from t where c >= 'Apple'
--# rows
select a from t where c <> 'Apple'
--# rows
select a from t where d = 1.5
--# rows
select a from t where d < 1.5
--# rows
select a from t where d >= 1.5
--# rows
select a from t where d <> 1.5
--# rows
select a from t where d = 0
--# rows
select a from t where d < 0
--# rows
select a from t where d >= 0
--# rows
select a from t where d <> 0
--# rows
select a from t where d = -2.25
--# rows
select a from t where d < -2.25
--# rows
select a from t where d >= -2.25
--# rows
select a from t where d <> -2.25
--# rows
select a from t where d = 99999999.99
--# rows
select a from t where d < 99999999.99
--# rows
select a from t where d >= 99999999.99
--# rows
select a from t where d <> 99999999.99
--# rows
select a from t where e = 1.5
--# rows
select a from t where e < 1.5
--# rows
select a from t where e >= 1.5
--# rows
select a from t where e <> 1.5
--# rows
select a from t where e = 0
--# rows
select a from t where e < 0
--# rows
select a from t where e >= 0
--# rows
select a from t where e <> 0
--# rows
select a from t where e = 'NaN'
--# rows
select a from t where e < 'NaN'
--# rows
select a from t where e >= 'NaN'
--# rows
select a from t where e <> 'NaN'
--# rows
select a from t where e = -1e-300
--# rows
select a from t where e < -1e-300
--# rows
select a from t where e >= -1e-300
--# rows
select a from t where e <> -1e-300
--# rows
select a from t where g = '2024-01-01'
--# rows
select a from t where g < '2024-01-01'
--# rows
select a from t where g >= '2024-01-01'
--# rows
select a from t where g <> '2024-01-01'
--# rows
select a from t where g = '2000-01-01'
--# rows
select a from t where g < '2000-01-01'
--# rows
select a from t where g >= '2000-01-01'
--# rows
select a from t where g <> '2000-01-01'
--# rows
select a from t where g = '0001-01-01'
--# rows
select a from t where g < '0001-01-01'
--# rows
select a from t where g >= '0001-01-01'
--# rows
select a from t where g <> '0001-01-01'
--# rows
select a from t where h = 100
--# rows
select a from t where h < 100
--# rows
select a from t where h >= 100
--# rows
select a from t where h <> 100
--# rows
select a from t where h = 0
--# rows
select a from t where h < 0
--# rows
select a from t where h >= 0
--# rows
select a from t where h <> 0
--# rows
select a from t where h = -9223372036854775808
--# rows
select a from t where h < -9223372036854775808
--# rows
select a from t where h >= -9223372036854775808
--# rows
select a from t where h <> -9223372036854775808
--# rows
select a, c from t where a = 1
--# rows
select a, c from t where a < 1
--# rows
select a, c from t where a <= 1
--# rows
select a, c from t where a > 1
--# rows
select a, c from t where a >= 1
--# rows
select a, c from t where a = 5
--# rows
select a, c from t where a < 5
--# rows
select a, c from t where a <= 5
--# rows
select a, c from t where a > 5
--# rows
select a, c from t where a >= 5
--# rows
select a, c from t where a = 10
--# rows
select a, c from t where a < 10
--# rows
select a, c from t where a <= 10
--# rows
select a, c from t where a > 10
--# rows
select a, c from t where a >= 10
--# rows
select a, c from t where a = 11
--# rows
select a, c from t where a < 11
--# rows
select a, c from t where a <= 11
--# rows
select a, c from t where a > 11
--# rows
select a, c from t where a >= 11
--# rows
select a, c from t where a = 0
--# rows
select a, c from t where a < 0
--# rows
select a, c from t where a <= 0
--# rows
select a, c from t where a > 0
--# rows
select a, c from t where a >= 0
--# rows
select a, c from t where a = -1
--# rows
select a, c from t where a < -1
--# rows
select a, c from t where a <= -1
--# rows
select a, c from t where a > -1
--# rows
select a, c from t where a >= -1
--# rows
select a from t where b >= 0 and b <= 15
--# rows
select a from t where b > 0 and b < 15
--# rows
select a from t where b between 0 and 15 and c is not null
--# rows
select a from t where b >= 10 and b <= 10
--# rows
select a from t where b > 10 and b < 10
--# rows
select a from t where b between 10 and 10 and c is not null
--# rows
select a from t where b >= 20 and b <= 2147483647
--# rows
select a from t where b > 20 and b < 2147483647
--# rows
select a from t where b between 20 and 2147483647 and c is not null
--# rows
select a from t where b >= -2147483648 and b <= 0
--# rows
select a from t where b > -2147483648 and b < 0
--# rows
select a from t where b between -2147483648 and 0 and c is not null
--# rows
select a from t where b >= 30 and b <= 10
--# rows
select a from t where b > 30 and b < 10
--# rows
select a from t where b between 30 and 10 and c is not null
--# rows
select a from t where b = 20 and a > 5
--# rows
select a from t where b = 20 and c = 'banana'
--# rows
select a from t where b = 20 or b = 10
--# rows
select a from t where b = 20 or c = 'apple'
--# rows
select a from t where a = 3 or a = 5
--# rows
select a from t where a = 3 and a = 4
--# rows
select a from t where a = null
--# rows
select a from t where b = null
--# rows
select a from t where b > null
--# rows
select x, y from u where x = 2
--# rows
select x, y from u where x >= 2 and x < 7
--# rows
select x, y from u where x is null
--# rows
select a from t where f
--# rows
select a from t where not f
--# rows
select a from t where f is true
--# rows
select a from t where f is false
--# rows
select a from t where f is not false
--# rows
select a from t where f is null
--# rows
select a from t where f is not null
--# rows
select a from t where f = true
--# rows
select a from t where f <> false
--# rows
select a from t where f and b > 10
--# rows
select a from t where f or b > 10
--# rows
select a from t where not (f or b > 10)
--# rows
select a from t where f is distinct from true
--# rows
select a from t where b is null
--# rows
select a from t where b is not null
--# rows
select a from t where c is null
--# rows
select a from t where c is not null
--# rows
select a from t where d is null
--# rows
select a from t where d is not null
--# rows
select a from t where e is null
--# rows
select a from t where e is not null
--# rows
select a from t where f is null
--# rows
select a from t where f is not null
--# rows
select a from t where g is null
--# rows
select a from t where g is not null
--# rows
select a from t where h is null
--# rows
select a from t where h is not null
--# rows
select a, b + h from t
--# rows
select a, b - 1 from t
--# rows
select a, b * b from t
--# rows
select a, h - 1 from t
--# rows
select a, h + 1 from t
--# rows
select a, b * 100000 from t
--# rows
select a, d * d from t
--# rows
select a, d - e from t
--# rows
select a, e * e from t
--# rows
select a, e + 1 from t
--# rows
select a, b / 2 from t
--# rows
select a, b % 7 from t
--# rows
select a, h / 3 from t
--# rows
select a, h % 5 from t
--# rows
select a, -h from t
--# rows
select a, abs(h) from t
--# rows
select a, d / 0.5 from t
--# rows
select a, e / 2 from t
--# rows
select a, b + 0.5 from t
--# rows
select a, h * 1.5 from t
--# rows
select a, b::int8 * b from t
--# rows
select d / 0
--# rows
select h % 0
--# rows
select e / 0.0
--# rows
select 1 % 0
--# rows
select 9223372036854775807 + 1
--# rows
select (-2147483648)::int4 / -1
--# rows
select 2147483647::int4 * 2
--# rows
select a, abs(-5) from t
--# rows
select a, abs(d) from t
--# rows
select a, lower('ABC') from t
--# rows
select a, upper(c) || lower(c) from t
--# rows
select a, length(c) + 1 from t
--# rows
select a, char_length(c) from t
--# rows
select a, substr(c, 1, 1) from t
--# rows
select a, substr(c, 0, 2) from t
--# rows
select a, substr(c, 3) from t
--# rows
select a, substr(c, -1, 3) from t
--# rows
select a, floor(-1.5::float8) from t
--# rows
select a, ceil(-1.5::float8) from t
--# rows
select a, round(2.5::float8) from t
--# rows
select a, round(-2.5::float8) from t
--# rows
select a, sqrt(2::float8) from t
--# rows
select a, sqrt(-1::float8) from t
--# rows
select a, floor(e) from t
--# rows
select a, round(e) from t
--# rows
select a, upper(substr(c, 1, 1)) || substr(c, 2) from t
--# rows
select a from t where b in (10, 20, 30)
--# rows
select a from t where b in (a * 10, 20)
--# rows
select a from t where c in ('apple', 'banana')
--# rows
select a from t where c not in ('apple', 'banana')
--# rows
select a from t where c in ('apple', null)
--# rows
select a from t where a in (1)
--# rows
select a from t where a not in (1, 2, 3)
--# rows
select a from t where b not between 10 and 20
--# rows
select a from t where b between symmetric 20 and 10
--# rows
select a from t where c like '%a%'
--# rows
select a from t where c like 'a_p%'
--# rows
select a from t where c like ''
--# rows
select a from t where c not ilike 'A%'
--# rows
select a from t where c like '%'
--# rows
select a from t where c ilike '%E'
--# rows
select a from t where coalesce(b, 0) = 0
--# rows
select a from t where nullif(c, '') is null
--# rows
select a from t where case when b is null then true else false end
--# rows
select a from t where case when f then b > 10 else b < 10 end
--# rows
select a, case when a < 3 then 'low' when a < 7 then 'mid' end from t
--# rows
select a, case when b is null then -1 else b end from t
--# rows
select a, case c when 'apple' then 1 when 'banana' then 2 else 0 end from t
--# rows
select a, coalesce(c, '') from t
--# rows
select a, coalesce(d, 0) from t
--# rows
select a, coalesce(e, -1) from t
--# rows
select a, coalesce(g, '1970-01-01') from t
--# rows
select a, nullif(c, 'apple') from t
--# rows
select a, nullif(a, 3) from t
--# rows
select nullif(date '2020-01-01', timestamptz '2020-01-02'), nullif(date '2020-01-01', timestamp '2020-01-01')
--# rows
select nullif(timestamp '2020-01-01 10:00', timestamptz '2020-01-01 11:00'), nullif(4::int4, 5::int8), nullif(4::int8, 4::int2)
--# rows
select date '5000000-01-01' in (timestamp '2020-01-01', timestamp '2020-01-02')
--# rows
select a, case when e > 1 then e end from t
--# rows
select count(*), count(f) from t
--# rows
select sum(a), avg(a) from t
--# rows
select min(a), max(a) from t
--# rows
select min(e), max(e) from t
--# rows
select sum(e), avg(e) from t
--# rows
select min(h), max(h) from t
--# rows
select sum(d) from t
--# rows
select avg(d) from t
--# rows
select min(f::int4), max(f::int4) from t
--# rows
select count(distinct f) from t
--# rows
select count(distinct d) from t
--# rows
select sum(b) filter (where f) from t
--# rows
select count(*) filter (where c like 'a%') from t
--# rows
select bool_and(b > 0), bool_or(b > 100) from t
--# rows
select max(c), min(c) from t
--# rows
select sum(b) + 1 from t
--# rows
select count(*) * 2 from t
--# rows
select avg(b)::int4 from t
--# rows
select c, count(*) from t group by c
--# rows
select c, min(a), max(a) from t group by c
--# rows
select f, count(*) from t group by f
--# rows
select f, min(a), max(a) from t group by f
--# rows
select g, count(*) from t group by g
--# rows
select g, min(a), max(a) from t group by g
--# rows
select b, f, count(*) from t group by b, f
--# rows
select b, f, min(a), max(a) from t group by b, f
--# rows
select d, count(*) from t group by d
--# rows
select d, min(a), max(a) from t group by d
--# rows
select b, sum(h) from t group by b having sum(h) > 0
--# rows
select b, count(*) from t group by b having count(*) = 1
--# rows
select b, count(*) from t group by b having b > 10
--# rows
select f, count(*) from t group by f having count(*) > 1
--# rows
select count(*) from t group by b having false
--# rows
select sum(b) from t where false
--# rows
select count(*), min(a) from t where a > 100
--# rows
select b, avg(d) from t group by b
--# rows
select x, count(*) from u group by x
--# rows
select y, count(distinct x) from u group by y
--# rows
select count(*) from u where x = 6
--# rows
select length(c), count(*) from t group by length(c)
--# rows ordered
select b, count(*) from t group by b order by count(*) desc, b nulls first
--# rows ordered
select c, sum(a) from t group by c order by sum(a), c nulls last
--# rows
select distinct f from t
--# rows
select distinct g from t
--# rows
select distinct b, f from t
--# rows
select distinct x from u
--# rows
select distinct y from u
--# rows
select distinct b % 3 from t
--# rows ordered
select distinct b from t order by b nulls last
--# rows ordered
select distinct c from t order by c
--# rows ordered
select a from t order by a desc
--# rows ordered
select a from t order by c, a
--# rows ordered
select a from t order by c desc, a
--# rows ordered
select a from t order by c nulls first, a
--# rows ordered
select a from t order by d, a
--# rows ordered
select a from t order by d desc nulls last, a
--# rows ordered
select a from t order by e, a
--# rows ordered
select a from t order by e desc, a
--# rows ordered
select a from t order by g, a
--# rows ordered
select a from t order by g desc, a
--# rows ordered
select a from t order by h, a
--# rows ordered
select a from t order by h desc, a
--# rows ordered
select a from t order by f, a
--# rows ordered
select a from t order by f desc, a
--# rows ordered
select a from t order by b + a
--# rows ordered
select a from t order by -a
--# rows ordered
select a from t order by length(c), a
--# rows ordered
select a from t order by coalesce(b, 0), a
--# rows ordered
select a, b from t order by a desc limit 1 offset 0
--# rows ordered
select a, b from t order by a desc limit 2 offset 9
--# rows ordered
select a, b from t order by a desc limit 100 offset 0
--# rows ordered
select a, b from t order by a desc limit 5 offset 5
--# rows ordered
select a, b from t order by a desc limit 0 offset 3
--# rows ordered
select a, b from t order by a desc limit 3 offset 100
--# rows ordered
select a from t where b is not null order by b, a limit 4
--# rows ordered
select a from t order by b nulls first, a limit 2
--# rows ordered
select x, y from u order by x nulls first, y
--# rows ordered
select k from s order by k
--# rows ordered
select v from s order by v nulls first
--# rows ordered
select w from s order by w desc nulls last
--# rows ordered
select a from t order by a limit 2 + 1
--# rows ordered
select a from t order by a offset 2 * 3
--# rows
select t1.a, t2.a from t t1 join t t2 on t1.b = t2.b
--# rows
select t1.a, t2.a from t t1 join t t2 on t1.a = t2.a + 1
--# rows
select t1.a, t2.a from t t1 left join t t2 on t1.b = t2.b and t1.a < t2.a
--# rows
select a, x, y from t join u on a = x where y <> 'six'
--# rows
select a, x, y from t join u on b = z
--# rows
select a, x from t join u on a = x and b = z
--# rows
select a, x from t join u on a < x where x < 3
--# rows
select a, x from t left join u on b = z
--# rows
select a, x from t left join u on b = z where x is not null
--# rows
select a, x from t left join u on b = z where x is null
--# rows
select a, x from t left join u on a = x where coalesce(y, 'n') = 'n'
--# rows
select a, x from t left join u on true where a < 3
--# rows
select a, x from t left join u on false
--# rows
select a, x from t right join u on b = z
--# rows
select a, x from t right join u on a = x where a is null
--# rows
select a, x from t right join u on a = x where a > 2
--# rows
select a, k from t join s on a = k
--# rows
select a, k from t left join s on a = k
--# rows
select a, x, k from t join u on a = x join s on x = k
--# rows
select a, x, k from t join u on a = x left join s on a = k
--# rows
select a, x, k from t left join u on a = x left join s on x = k
--# rows
select a, x, k from t join u on a = x join s on k = a where y like 's%'
--# rows
select t1.a, t2.a, t3.a from t t1 join t t2 on t1.a = t2.a join t t3 on t2.b = t3.b
--# rows
select t1.a, t2.a, t3.a, t4.a from t t1 join t t2 on t1.b = t2.b join t t3 on t2.a = t3.a join t t4 on t3.c = t4.c
--# rows
select count(*) from t t1, t t2, u where t1.a = t2.a and t2.a = x
--# rows
select count(*) from t, u, s
--# rows
select count(*) from t t1, t t2 where t1.b = t2.b
--# rows
select count(*) from t t1, t t2 where t1.b < t2.b
--# rows
select t.a, u.x from t, u where t.a = u.x and t.b > 10
--# rows
select a from t, u where a = x and y = 'two'
--# rows ordered
select a, y from t join u on a = x order by a, y
--# rows
select a, sum(z) from t join u on a = x group by a
--# rows
select y, count(*) from t join u on b = z group by y
--# rows
select a from t join (select x from u where x > 1) v on a = v.x
--# rows
select a, v.n from t join (select x, count(*) n from u group by x) v on a = v.x
--# rows
select a, x from t join u on a = x or b = z
--# rows
select a, x from t join u on a::int8 = x::int8
--# rows
select a from t natural join (select 1 as a) v
--# rows
select a, x from t join u on a = x and x = 2
--# rows
select a, x from t left join u on a = x and a = 2
--# rows
select a from t where exists (select 1 from u where z = b)
--# rows
select a from t where not exists (select 1 from u where z = b)
--# rows
select a from t where exists (select 1 from u)
--# rows
select a from t where exists (select 1 from u where false)
--# rows
select a from t where not exists (select 1 from u where x = a and y = 'two')
--# rows
select a from t where b in (select z from u)
--# rows
select a from t where b not in (select z from u)
--# rows
select a from t where b not in (select z from u where z is not null)
--# rows
select a from t where c in (select y from u)
--# rows
select a from t where c not in (select y from u)
--# rows
select a from t where a in (select x from u where y like 's%')
--# rows
select a from t where a in (select x + 1 from u)
--# rows
select a from t where a not in (select x from u where x > 100)
--# rows
select a from t where a in (select k from s) and b > 0
--# rows
select a from t where a = (select max(x) from u)
--# rows
select a from t where b > (select avg(z) from u)
--# rows
select a, (select count(*) from u) from t where a < 3
--# rows
select (select max(a) from t), (select min(x) from u)
--# rows
select a from t where b = (select z from u where x = 1)
--# rows
select a from t where b = (select z from u where x = 100)
--# rows
select a from t where a = (select x from u where x = 2)
--# rows
select a from t where exists (select 1 from u where x = a) and exists (select 1 from s where k = a)
--# rows
select a from t where exists (select 1 from u where x = a) or b = 30
--# rows
select x from u where x in (select a from t where b = 20)
--# rows
select x from u where not exists (select 1 from t where a = x)
--# rows
select count(*) from t where a in (select x from u)
--# rows
select a from t where b = any (select z from u where x > 1)
--# rows
select a from t where a in (select x from u) and a not in (select k from s)
--# rows
select a, b::numeric from t
--# rows
select a, d::float8 from t
--# rows
select a, e::numeric from t
--# rows
select a, h::int4 from t
--# rows
select a, a::int2 from t
--# rows
select a, c::text from t
--# rows
select a, f::text from t
--# rows
select a, g::text from t
--# rows
select a, d::text from t
--# rows
select a, e::text from t
--# rows
select a, b::float4 from t
--# rows
select a, g::timestamp from t
--# rows
select a, a::bool from t
--# rows
select a, h::float8 from t
--# rows
select '1.5'::float8
--# rows
select '-0'::float8
--# rows
select 'Infinity'::float8
--# rows
select '1e400'::float8
--# rows
select '2024-02-30'::date
--# rows
select '2024-02-29'::date + 1
--# rows
select '99999'::int2
--# rows
select 'true'::bool
--# rows
select 'yes'::bool
--# rows
select 'maybe'::bool
--# rows
select 100000::int2
--# rows
select 1.5::int4
--# rows
select 2.5::int4
--# rows
select -2.5::int4
--# rows
select '  42  '::int8
--# rows
select 12345678901::int4
--# rows
select 'abc'::varchar(2)
--# rows
select 'ab   '::char(3)
--# rows
select k * 2 from s
--# rows
select k::int4 * 1000 from s
--# rows
select v || '!' from s
--# rows
select w + interval '1 day' from s
--# rows
select a, g - 1 from t where g is not null and a <> 7
--# rows
select a, g - '2024-01-01' from t where g is not null
--# rows
select a from t where g = '2024-01-01'::date
--# rows
select a from t where g < now()
--# rows
select k, v from s where v like '%' and k > 0
--# rows after=t
insert into t values (20, 20, 'twenty', 20, 20, true, '2020-02-20', 20)
--# rows after=t
insert into t (a, b) values (21, 1), (22, 2), (23, null)
--# rows after=t
insert into t (a, b) select x + 50, z from u where x is not null
--# rows after=t
insert into t (a) values (null)
--# rows after=t
insert into t (a, b) values (24, 'x')
--# rows after=t
insert into t (a, b) values (25, 2147483648)
--# rows after=t
insert into t (a, d) values (26, 123456789.123)
--# rows after=t
insert into t (a, c) values (27, 'a'), (27, 'b')
--# rows after=t
insert into t (a, h) values (28, 1) returning a + h, c
--# rows after=u
insert into u values (null, null, null) returning *
--# rows after=s
insert into s (k, v) values (5, 'abcdefghijk')
--# rows after=s
insert into s (v) values ('x')
--# rows after=s
insert into s values (6, 'x', '2024-02-30 00:00:00')
--# rows after=t
update t set b = 0
--# rows after=t
update t set b = b * 2 where b > 1000
--# rows after=t
update t set c = c || c where c is not null returning a, c
--# rows after=t
update t set a = a + 100 where a > 5
--# rows after=t
update t set a = a + 1
--# rows after=t
update t set h = h + 1 where a = 4
--# rows after=t
update t set d = d * 10 where a = 5
--# rows after=t
update t set f = not f, g = g + 1 where f is not null and g < '9999-01-01'
--# rows after=t
update t set b = (select max(z) from u) where a = 1 returning b
--# rows after=t
update t set b = 1 where a in (select x from u) returning a
--# rows after=u
update u set y = 'dup' where x = 6 returning x, y
--# rows after=t
delete from t where c is null returning a
--# rows after=t
delete from t where a in (select x from u)
--# rows after=t
delete from t where exists (select 1 from u where z = b) returning a, b
--# rows after=t
delete from t
--# rows after=u
delete from u where x = 2 returning y
--# rows after=s
delete from s where w < '2000-01-01' returning k
--# rows
select a from t where a not in (select k from s)
--# rows
select k from s where k not in (select a from t)
--# rows
select k from s where k not in (select b from t)
--# rows
select k from s where k not in (select b from t where b is not null)
--# rows
select a from t where a not in (select count(*) from u group by y)
--# rows
select a from t where 1 / (b - 10) > 0 and a <> 1 and a <> 3 and a <> 7
--# rows
select a from t where b - 10 <> 0 and 100 / (b - 10) > 1 and a <> 7
--# rows after=s
update s set v = v || 'xxxx' where k = 1 returning k, v
--# rows after=s
update s set v = v || 'x         ' returning k, v
--# rows after=s
insert into s (k, v) select a, c || '         ' from t where a < 4 returning k, v
--# rows after=s
insert into s (k, v) select a, c || 'xxxxxxxxxx' from t where a < 3 returning k, v
--# rows
select t.a from t left join u on u.x = t.a where (u.x is not null) is false
--# rows
select t.a, u.y from t left join u on u.x = t.a where (u.x = 1 and t.a = 1) is false
--# rows
select t.a, u.y from t left join u on u.x = t.a where (u.y = 'one') is true
--# rows
select a from t where a < 0 and b = (select z from u)
--# rows
select case when a > 100 then (select z from u) end from t where a < 3
--# rows
select a from t where c = 'none' and b = (select z from u)
--# rows
select a from t where c = (select y from u) and d > 1000
--# rows
select a from t where d > 1000 and c = (select y from u)
--# rows
select x from u where z = (select b from t) and x > 1000
--# rows
select a from t where a = b and b > 1000 and a > 0
--# rows
select x from u where x + 0 = z - 0 and y > 'z' and z = (select b from t)
--# rows
select x from u where x > 1000 and x = 1 / 0
--# rows
select x from u where x > 1000 and x = 1 / 1
--# rows
select x from u where x > 1000 and (x + 1 / 0)::int8 = 1
--# rows
select x from u where x > 1000 and -(1 / 0) = x
--# rows
select x from u where x > 1000 and x in (1, 2 / 0)
--# rows
select x from u where x > 1000 and abs(1 / 0) = x
--# rows
select x from u where x > 1000 and case when x = 1 then 1 / 0 end = x
--# rows
select case when a > 100 then 1 / 0 end from t where a < 3
--# rows
select greatest(a, 2), least(a, null, 2), greatest(null, null) from t order by a, b
--# rows
select greatest(1, 2.5), least(1.50, 1.5), greatest('a', 'B'), least(1::int2, 2::int8)
--# rows
select greatest('NaN'::float8, 1), least('NaN'::float8, 1), greatest(1.0, 1.00), least(date '2020-01-01', timestamp '2019-05-05 01:00')
--# rows
select sum(greatest(a, 0)), max(least(a, 3)) from t where greatest(a, 1) > 0
--# rows
select count(*) from t where least(a, 1 / nullif(a, a)) is null
--# rows
select greatest(1, 1 / 0)
--# rows
select case a when 1 then 'one' when 2 then 'two' else 'more' end, coalesce(nullif(a, 1), -1) from t order by a, b
--# rows
select normalize('é'), normalize(U&'e\0301', nfc), normalize('ﬁ', nfkd), 'é' is normalized, U&'e\0301' is not nfc normalized
--# rows
select parse_ident('"Some".thing'), (parse_ident('a.b', false))[2]
--# rows
select pg_size_pretty(123456789::int8), pg_size_pretty(1e15), pg_size_bytes('1.5 GB'), unicode_version(), unicode_assigned('a')
--# rows
select percentile_cont(0.5) within group (order by b), percentile_disc(0.5) within group (order by b), mode() within group (order by b) from t
--# rows
select percentile_cont(0.25) within group (order by a desc), percentile_disc(0.25) within group (order by a desc), percentile_disc(0) within group (order by a), percentile_disc(1) within group (order by a) from t
--# rows
select f, percentile_cont(0.3) within group (order by a), percentile_disc(0.3) within group (order by c), mode() within group (order by c desc) from t group by f
--# rows
select percentile_cont(array[0, 0.25, null, 1, 0.5]) within group (order by a), percentile_disc(array[[0.9, 0.1], [null, 0.5]]) within group (order by c) from t
--# rows
select percentile_disc('{}') within group (order by c), percentile_cont(null::float8[]) within group (order by a), percentile_cont(null::float8) within group (order by a) from t
--# rows
select percentile_disc('[2:3]={0.5,1}'::float8[]) within group (order by d) from t
--# rows
select percentile_cont(array[0.05,0.1,0.15,0.2,0.3,0.4,0.5,0.6,0.7,0.8,0.95]) within group (order by a), percentile_disc(array[0.95,0.1,0.15,0.2,0.3,0.4,0.5,0.6,0.7,0.8]) within group (order by g) from t
--# rows
select percentile_cont(0.5) within group (order by iv), percentile_cont('{0,0.3,1}') within group (order by iv), mode() within group (order by iv) from m where iv < 'infinity' and iv > '-infinity'
--# rows
select percentile_cont(0.5) within group (order by a), percentile_disc(0.5) within group (order by a), mode() within group (order by a), percentile_disc('{0.5}') within group (order by a) from t where a > 100
--# rows
select percentile_disc(2) within group (order by a) from t where false
--# rows
select percentile_disc('{2}') within group (order by a) from t where false
--# rows
select percentile_disc('{0.5,-0.1,3}') within group (order by a) from t
--# rows
select percentile_cont(1.5) within group (order by a) from t
--# rows
select percentile_cont('NaN'::float8) within group (order by a) from t
--# rows
select percentile_disc('-Infinity'::float8) within group (order by a) from t
--# rows
select b, percentile_disc(0.5) within group (order by a) filter (where a > 3) from t group by b
--# rows
select x, percentile_cont(x / 10.0) within group (order by z) from u group by x
--# rows
select x, percentile_cont(x) within group (order by z) from u group by x
--# rows
select x, percentile_cont(0.5) within group (order by z) + sum(z) from u group by x having percentile_disc(0.5) within group (order by z) > 5
--# rows
select b, sum(1 / (b - 10)) from t group by b having b > 10 order by b
--# rows
select b % 100, count(*), max(100 / (b % 100 - 10)) from t group by b % 100 having b % 100 > 11 and count(*) > 0 order by 1
--# rows
select b, percentile_disc(b / 100.0) within group (order by a) from t where b < 200 group by b having b between 0 and 50 order by b
--# rows
select count(*), sum(a) from t having false
--# rows
select count(*), sum(a) from t having null::boolean is null
--# rows
select b, count(*) from t group by b having b is null
--# rows
select a, x, count(*) from t join u on a = x group by a, x having a > 2 and x < 9 order by a
--# rows
select a, y, count(*) from t left join u on a = x group by a, y having y is null order by a
--# rows
select a, y, count(*) from t left join u on a = x group by a, y having y > '' order by a
--# rows
select b, count(*) from t group by b having b = (select min(b) from t)
--# rows
select b, count(*) from t group by b having b in (select z from u) and b > 0 order by b
--# rows
select g, count(*) from (select a % 3 as g, b from t) s group by g having g <> 1 order by g
--# rows
select b, count(*) from t group by b having 1 / (count(*) - count(*)) > 0 and b < -1000
--# rows
select k, mode() within group (order by v), mode() within group (order by d), percentile_disc(0.5) within group (order by a) from r group by k
--# rows
select mode() within group (order by v), percentile_disc(0.6) within group (order by v) from s
--# rows
select mode() within group (order by b nulls first), mode() within group (order by b desc) from t
--# rows
select rank(3) within group (order by a), dense_rank(3) within group (order by a), percent_rank(3) within group (order by a), cume_dist(3) within group (order by a) from t
--# rows
select rank(20) within group (order by b), dense_rank(20) within group (order by b), percent_rank(20) within group (order by b), cume_dist(20) within group (order by b) from t
--# rows
select rank(20) within group (order by b desc), dense_rank(20) within group (order by b desc nulls last), percent_rank(20) within group (order by b desc), cume_dist(20) within group (order by b desc) from t
--# rows
select rank(null) within group (order by b), dense_rank(null) within group (order by b), percent_rank(null) within group (order by b), cume_dist(null) within group (order by b) from t
--# rows
select rank(20, 'b') within group (order by b, c), dense_rank(20, 'banana') within group (order by b, c desc), cume_dist(20, 'banana') within group (order by b, c) from t
--# rows
select rank(1.5) within group (order by a), rank(1) within group (order by d), rank('b') within group (order by c), dense_rank('x', 1) within group (order by 'y', a) from t
--# rows
select rank(1) within group (order by a), dense_rank(1) within group (order by a), percent_rank(1) within group (order by a), cume_dist(1) within group (order by a) from t where false
--# rows
select f, rank(2) within group (order by a) filter (where b > 10), percent_rank(5) within group (order by a) from t group by f
--# rows
select b, rank(b / 5) within group (order by a) from t group by b
--# rows
select f, percentile_disc((select 0.5)) within group (order by a) from t group by f
--# rows
select sum(p) from (select percentile_disc(0.5) within group (order by a) as p from t group by b) q
--# rows
select a from t where a = (select percentile_disc(0.5) within group (order by x) from u)
--# rows
select percentile_disc(0.5) within group (order by '[1]'::json) from t
--# rows
select percentile_disc('{0.5}') within group (order by a) from r where k = 1
--# rows
select percentile_cont(0.5) within group (order by e), percentile_cont('{0.1,0.9}') within group (order by e) from t where e < 1e10
--# rows
select percentile_cont(0.5) within group (order by d), percentile_disc(0.5) within group (order by d) from t
--# rows
select greatest('{}'::json, '{}')
--# rows
select greatest('1'::json, null)
--# rows
select least('{1}'::json[])
--# rows
select least('1'::jsonb, '2'), greatest(array[1,2], array[1,3])
--# rows
select nullif(20, b), nullif('apple', c), nullif(null, a) from t
--# rows
select nullif(1, 1 / a) from t
--# rows
select nullif(1, 1 / (a - 1)) from t
--# rows
select b, mode() within group (order by c) filter (where a > 8) from t group by b
--# rows
select pg_size_bytes('1.000000000000000000000000000000 PB')
--# rows
select every(f), bool_and(f), bool_or(f) from t where f is not null
--# rows
select +b, -b, -d from t where a < 4
--# rows
select * from (select a from t where a > 1 / 0 offset 0) s where false
--# rows
select * from (select a from t where a > 1 / 0 offset 0) s where null
--# rows
select a from t where a / 0 > 1 and exists (select 1 from u where x = -999)
--# rows
select a from t where a / 0 > 1 and not exists (select 1 from u)
--# rows
select a from t where exists (select 1 from u where z = 5)
--# rows
select x from u where not exists (select 1 from t where b = -1)
--# rows
select '2024-01-01 12:00:00.6'::timestamp(0)
--# rows
select w::timestamp(0) from s
--# rows
select x from (values (1), (3)) l (x) right join (values (2), (3)) r (x) using (x)
--# rows
select x from (values (1), (3)) l (x) left join (values (2), (3)) r (x) using (x)
--# rows
select b, count(*) from t group by b having exists (select 1 from u where x = b) order by b
--# rows
select b from t group by b having not exists (select 1 from u where z = b) order by b
--# rows
select a from t where b not between 20 and 10 order by a
--# rows
select a from t where d in (select x from u) order by a
--# rows
select a from t where e not in (select z from u where z is not null) order by a
--# rows
select a from t where a = any (select k from s) order by a
--# rows
values (2), (1) limit 1
--# rows
values (2), (1) offset 1
--# rows
select sum(1/0) from t having false
--# rows
select count(*) from t group by b, 1/0 having null
--# rows
select * from t join u on 1/0 = 1 where false
--# rows
select * from (select a from t where a > 1 / 0 limit 5) s join u on true where false
--# rows
select * from (select sum(1/0) from t) x where false
--# rows
select * from (select a from t where a > 1/0 order by a) x where false
--# rows
select * from u where false and x = (select a from t where a > 1/0 limit 1)
--# rows
select a, concat(a, '-', c, null, f), concat_ws('/', a, c, g) from t order by a
--# rows
select concat('x'), concat_ws(null, 'a', 'b'), concat_ws(',', null, null), concat_ws('x')
--# rows
select concat_ws(',', 'a'), num_nulls(null, 1, 'x'), num_nonnulls(null, 1, 'x')
--# rows
select concat()
--# rows
select num_nulls()
--# rows
select concat_ws(',')
--# rows
select format('%s of %L is %I', a, c, c) from t where a < 4 order by a
--# rows
select format('100%%'), format('%s', null), format('%2$s-%1$s', 1, 'b')
--# rows
select format('%')
--# rows
select format('%I', null)
--# rows
select quote_literal(a), quote_literal(c), quote_nullable(b), quote_nullable('x'), quote_nullable(null) from t order by a
--# rows
select quote_literal(null), quote_ident('Mixed'), quote_ident(c) from t where a < 3 order by a
--# rows
select trim(both 'a' from c), trim(leading from '  x '), trim(trailing 'xy' from 'abxyx') from t where a < 4 order by a
--# rows
select overlay('abcdef' placing 'XX' from 3), overlay('abcdef' placing 'XX' from 3 for 0), position('na' in c) from t order by a
--# rows
select substring(c from 2 for 3), substring(c from 2), substring(c for 2), left(c, -1), right(c, 2) from t order by a
--# rows
select upper(c), count(*) from t group by upper(c) order by 1
--# rows
select a from t where length(c) > 5 and md5(c) like '%a%' order by a
--# rows
select a from t where starts_with(c, 'a') or lpad(c, 2) = 'ch' order by a
--# rows
select round(d, 1), trunc(d), ceil(d), floor(d), sign(d), abs(d), scale(d) from t order by a
--# rows
select round(b, -1), mod(b, 7), div(d, 2), gcd(b, 15), power(a, 2), sqrt(a::float8) from t order by a
--# rows
select ln(a), exp(0), sin(0), atan2(0, 1), pi(), degrees(pi()) from t where a = 1
--# rows
select encode(sha256('abc'::bytea), 'hex'), md5('abc'::bytea), encode('abc', 'base64'), decode('616263', 'hex')
--# rows
select width_bucket(d, 0, 10, 5), width_bucket(e, 0, 10, 5) from t where a in (1, 2, 6, 9) order by a
--# rows
select get_byte(c::bytea, 0) from t where c is not null order by a
--# rows
select scale(d) is null, a from t where scale(d) is not null order by a
--# rows
select repeat(c, 2) || reverse(c), split_part(c, 'a', 2), translate(c, 'an', 'x'), replace(c, 'an', '') from t order by a
--# rows
select a from t where chr(b) = 'x' and a = 100
--# rows
select concat(1, 2) = '12', coalesce(concat(null), 'n')
--# rows
select upper(1)
--# rows
select concat(distinct 1)
--# rows
select lower('A', 'B')
--# rows
select (1/0)::float8::text from s where false
--# rows
select (1/0)::float8::text from t where a > 100
--# rows
select ('2024-01-01'::date)::text || (1/0)::text from t where a > 100
--# rows
select a from t where c = (1/0)::float8::text and a > 100
--# rows
select concat('a', 1/0) from t where a > 100
--# rows
select upper(concat(1/0)) from t where a > 100
--# rows
select concat('a', case when a > 100 then 1/0 end) from t where a = 1
--# rows
select concat(1, 'x')::int from t where a > 100
--# rows
select 2.0::float8 ^ 3, @ (-5), @ b, |/ 16.0::float8, ||/ 8.0::float8, 'abc' ^@ 'a' from t where a = 1
--# rows
select a from t where c ^@ 'app' and @ d > 1 order by a
--# rows
select bit_length(repeat('x', 1000)), length(repeat('abc', 7)), repeat('abc', 5), repeat('', 3), repeat('a', -1)
--# rows
select quote_ident('select'), quote_ident('selects'), quote_ident('abort'), quote_ident('_a1'), quote_ident('1a'), quote_ident('')
--# rows
select translate(c, 'zyxwvutsrqponmlkjihgfedcbazyxwvutsrqponm', 'ZYXWVUTSRQPONMLKJIHGFEDCBA'), trim('zyxwvutsrqponmlkjihgfedcb' || 'zyxwvutsrqp' from c) from t order by a
--# rows
select translate('été noël zz', 'zyxwvutsrqponmlkjihgfedcbaéë', 'ZYXWVUTSRQPONMLKJIHGFEDCBAE'), btrim('ééabcë', 'zyxwvutsrqponmlkjihgfedcéë')
--# rows
select format('%I %L %s', 'select', 'it''s', 1.5), format('%I|%L|%10I', a, d, c) from t where a < 3 order by a
--# rows
select var_pop(a), var_samp(a), variance(a), stddev_pop(a), stddev_samp(a), stddev(a) from t
--# rows
select variance(a::int2), stddev(a::int8), stddev_samp(d), var_pop(a::float4), stddev(a::float8 / 3) from t
--# rows
select f, count(*), variance(b), stddev_pop(b) filter (where a > 2) from t group by f order by f
--# rows
select variance(a), stddev(a), var_pop(a), corr(a, a), regr_count(a, a) from t where a > 100
--# rows
select variance(9223372036854775807), stddev_pop(-9223372036854775808), variance('NaN'::numeric), var_pop('Infinity'::numeric), var_pop('inf'::float8)
--# rows
select regr_count(b, a), regr_avgx(b, a), regr_avgy(b, a), regr_sxx(b, a), regr_syy(b, a), regr_sxy(b, a) from t
--# rows
select regr_slope(b, a), regr_intercept(b, a), regr_r2(b, a), corr(b, a), covar_pop(b, a), covar_samp(b, a) from t
--# rows
select regr_r2(1, a), regr_slope(a, 1), corr(1, a), regr_intercept(2 * a + 1, a), covar_samp(a, a) filter (where a = 1) from t
--# rows
select regr_sxy('2', a), regr_avgx(a, '3') from t
--# rows
select bit_and(a), bit_or(a), bit_xor(a), bit_and((b % 100)::int2), bit_or(b::int8), bit_xor(distinct b) from t
--# rows
select bit_and(a) from t where a > 100
--# rows
select any_value(c), any_value(d), any_value(f), any_value('x') from t where a = 1
--# rows
select stddev(distinct b), variance(distinct f::int) from t having stddev(b) > 0
--# rows
select 1 from t having regr_count(b, a) > regr_count(a, b)
--# rows
select var_pop(a::numeric / 7) from t
--# rows
select var_pop(round(a::numeric / 7, 9)), stddev(round(a::numeric / 7, 9)) from t
--# rows
select var_pop((case when a = 1 then '1e200'::float8 else '-1e200'::float8 end)) from t
--# rows
select regr_sxx((case when a = 1 then '1e200'::float8 else '-1e200'::float8 end), 1) from t
--# rows
select regr_sxx(1, (case when a = 1 then '1e200'::float8 else '-1e200'::float8 end)) from t
--# rows
select regr_syy((case when a = 1 then '1e200'::float8 else '-1e200'::float8 end), 1) from t
--# rows
select regr_syy(1, (case when a = 1 then '1e200'::float8 else '-1e200'::float8 end)) from t
--# rows
select corr((case when a = 1 then '1e200'::float8 else '-1e200'::float8 end), 1) from t
--# rows
select corr(1, (case when a = 1 then '1e200'::float8 else '-1e200'::float8 end)) from t
--# rows
select regr_count((case when a = 1 then '1e200'::float8 else '-1e200'::float8 end), (case when a = 1 then '1e200'::float8 else '-1e200'::float8 end)) from t
--# rows
select regr_avgx(1, '1.7e308'::float8) from t
--# rows
select regr_sxy(case when a = 1 then '1e160'::float8 else '-1e160'::float8 end, case when a = 1 then '1e150'::float8 else '-1e150'::float8 end) from t
--# rows
select regr_sxx((case when a = 1 then 'inf'::float8 else a::float8 end), a), regr_sxx(a, (case when a = 1 then 'inf'::float8 else a::float8 end)), regr_syy((case when a = 1 then 'inf'::float8 else a::float8 end), a), regr_syy(a, (case when a = 1 then 'inf'::float8 else a::float8 end)), regr_sxy((case when a = 1 then 'inf'::float8 else a::float8 end), a), regr_sxy(a, (case when a = 1 then 'inf'::float8 else a::float8 end)), corr((case when a = 1 then 'inf'::float8 else a::float8 end), a), corr(a, (case when a = 1 then 'inf'::float8 else a::float8 end)), regr_avgx((case when a = 1 then 'inf'::float8 else a::float8 end), a), regr_avgx(a, (case when a = 1 then 'inf'::float8 else a::float8 end)), regr_avgy((case when a = 1 then 'inf'::float8 else a::float8 end), a), regr_avgy(a, (case when a = 1 then 'inf'::float8 else a::float8 end)), regr_slope((case when a = 1 then 'inf'::float8 else a::float8 end), a), regr_slope(a, (case when a = 1 then 'inf'::float8 else a::float8 end)), regr_r2((case when a = 1 then 'inf'::float8 else a::float8 end), a), regr_r2(a, (case when a = 1 then 'inf'::float8 else a::float8 end)), stddev((case when a = 1 then 'inf'::float8 else a::float8 end)) from t
--# rows
select regr_sxx((case when a = 1 then '1'::float8 else '-inf'::float8 end), a), regr_sxx(a, (case when a = 1 then '1'::float8 else '-inf'::float8 end)), regr_syy((case when a = 1 then '1'::float8 else '-inf'::float8 end), a), regr_syy(a, (case when a = 1 then '1'::float8 else '-inf'::float8 end)), regr_sxy((case when a = 1 then '1'::float8 else '-inf'::float8 end), a), regr_sxy(a, (case when a = 1 then '1'::float8 else '-inf'::float8 end)), corr((case when a = 1 then '1'::float8 else '-inf'::float8 end), a), corr(a, (case when a = 1 then '1'::float8 else '-inf'::float8 end)), regr_avgx((case when a = 1 then '1'::float8 else '-inf'::float8 end), a), regr_avgx(a, (case when a = 1 then '1'::float8 else '-inf'::float8 end)), regr_avgy((case when a = 1 then '1'::float8 else '-inf'::float8 end), a), regr_avgy(a, (case when a = 1 then '1'::float8 else '-inf'::float8 end)), regr_slope((case when a = 1 then '1'::float8 else '-inf'::float8 end), a), regr_slope(a, (case when a = 1 then '1'::float8 else '-inf'::float8 end)), regr_r2((case when a = 1 then '1'::float8 else '-inf'::float8 end), a), regr_r2(a, (case when a = 1 then '1'::float8 else '-inf'::float8 end)), stddev((case when a = 1 then '1'::float8 else '-inf'::float8 end)) from t
--# rows
select regr_sxx((case when a = 1 then 'NaN'::float8 else a::float8 end), a), regr_sxx(a, (case when a = 1 then 'NaN'::float8 else a::float8 end)), regr_syy((case when a = 1 then 'NaN'::float8 else a::float8 end), a), regr_syy(a, (case when a = 1 then 'NaN'::float8 else a::float8 end)), regr_sxy((case when a = 1 then 'NaN'::float8 else a::float8 end), a), regr_sxy(a, (case when a = 1 then 'NaN'::float8 else a::float8 end)), corr((case when a = 1 then 'NaN'::float8 else a::float8 end), a), corr(a, (case when a = 1 then 'NaN'::float8 else a::float8 end)), regr_avgx((case when a = 1 then 'NaN'::float8 else a::float8 end), a), regr_avgx(a, (case when a = 1 then 'NaN'::float8 else a::float8 end)), regr_avgy((case when a = 1 then 'NaN'::float8 else a::float8 end), a), regr_avgy(a, (case when a = 1 then 'NaN'::float8 else a::float8 end)), regr_slope((case when a = 1 then 'NaN'::float8 else a::float8 end), a), regr_slope(a, (case when a = 1 then 'NaN'::float8 else a::float8 end)), regr_r2((case when a = 1 then 'NaN'::float8 else a::float8 end), a), regr_r2(a, (case when a = 1 then 'NaN'::float8 else a::float8 end)), stddev((case when a = 1 then 'NaN'::float8 else a::float8 end)) from t
--# rows
select stddev(12345678901234567890.5::numeric * a), var_samp(1234567890123456789::numeric - a), var_pop(a * 0.00001) from t
--# rows
select var_pop(9999999999999999999999999999999999999::numeric * a) from t
--# rows
select stddev((case when a = 1 then 1000000000000000000 else 1.5 end)::numeric), variance((case when a = 1 then 5 else 0.000000001 end)::numeric) from t
--# rows
select f, variance(a * 1.10), any_value(1) from t group by f order by f
--# rows
select a & 6, a | 8, a # 3, ~a, a << 2, a >> 1, (a::int2 << 14), (-a)::int2 >> 1, a::int8 << 60, -a >> 33, a::int8 >> 65 from t order by a
--# rows
select b & a, count(*) from t where (b | 1) # 1 = b and ~b is not null group by b & a order by 1
--# rows
select * from m order by k
--# rows
select k, h + iv, h - iv, ht + iv, ht - iv, h - time '01:00', iv + h from m where iv is not null order by k
--# rows
select k, z + iv, z - iv, iv + z, z - timestamptz '2000-01-01 00:00+00', g + iv, g - iv, g + h, g + ht, h + g from m where k < 4 order by k
--# rows
select k, -iv, iv * 2.5, 1.5 * iv, iv / 3, iv + iv, iv - interval '1 day' from m where k < 4 order by k
--# rows
select g + 1, 1 + g, g - 1, g - date '2000-01-01', g - g from m where k = 1
--# rows
select k, z at time zone 'America/New_York', z at time zone 'UTC' at time zone 'EST', ht at time zone interval '-3:00', z::timestamp at time zone 'Asia/Kolkata', z at local from m where z is not null order by k
--# rows
select iv, count(*) from m group by iv order by iv
--# rows
select h, ht, count(*), max(z) from m group by h, ht order by h, ht
--# rows
select sum(iv), avg(iv) from m where k < 4
--# rows
select min(h), max(h), min(ht), max(ht), min(z), max(z), min(iv), max(iv), sum(h) from m
--# rows
select count(distinct iv), count(distinct ht), count(distinct z) from m
--# rows
select a.k, b.k from m a join m b on a.iv = b.iv order by 1, 2
--# rows
select a.k, b.k from m a join m b on a.ht < b.ht and a.z >= b.z order by 1, 2
--# rows
select k from m where z > g and z >= '2000-01-01'::timestamp order by k
--# rows
select k from m where g in ('2024-03-10'::timestamptz, '2000-01-01 00:00+00') order by k
--# rows
select k from m where g < z or z::timestamp = g order by k
--# rows
select k from m where h between '01:00' and '13:00' order by k
--# rows
select k from m where iv in ('30 days', '1 day') order by k
--# rows
select k from m where h in ('24:00', '02:30') or ht = '00:00-08' order by k
--# rows
select k, coalesce(iv, '1 mon'), nullif(iv, '30 days'), case when iv > '1 day' then h else '00:00' end from m order by k
--# rows
select g::timestamptz, z::date, z::time, z::timetz, z::timestamp, h::interval, iv::time, ht::time, h::text, iv::text from m where k = 1
--# rows
select interval '1' year, interval '1' month, interval '1' day, interval '1' hour, interval '1' minute, interval '1' second, interval '1-2' year to month
--# rows
select interval '1 2:03' day to minute, interval '1 2:03:04.567' day to second(1), interval '2:03' minute to second, interval(2) '1.2345', interval '1.2345'::interval(2)
--# rows
select '1'::text::interval year, cast('12' as interval month), interval '3 days 4 hours'::interval day
--# rows
select cast(null as interval year), interval '1 year 2 months' = interval '14 months', interval '1' year + interval '1' month
--# rows
select time(2) '12:34:56.789', time '12:34:56.789'::time(1), timetz(0) '12:34:56.789+02', timestamptz(3) '2001-02-03 04:05:06.78965+00', timestamp(0) '2001-02-03 04:05:06.5'
--# rows
select time with time zone '04:05:06+02', time without time zone '04:05:06', timestamp with time zone '2001-02-03 04:05:06+07'
--# rows
select time '25:00'
--# rows
select timestamptz '2001-02-30 00:00+00'
--# rows
select interval '1 fortnight'
--# rows
select interval '1 2:03' hour
--# rows
select h + interval '1 day 2 hours', h || ' o''clock' from m where h is not null order by k
--# rows
select g + 2147483647 from m where k = 1
--# rows
select z + interval '300000 years' from m where k = 1
--# rows
select 'infinity'::timestamptz - 'infinity'::timestamptz
--# rows
select 'infinity'::timestamp - now()::timestamp from m where false
--# rows
select iv / 0 from m where k = 1
--# rows
select isfinite(g), isfinite(z), isfinite(iv), justify_hours(iv), justify_days(iv), justify_interval(iv) from m where k < 5 order by k
--# rows
select timezone('PST8PDT', z), timezone(interval '2 hours', z), timezone('Nowhere/City', z) from m where k = 1
--# rows
select timezone('PST8PDT', z), timezone(interval '2 hours', z), "time"(z), date(z), "interval"(h) from m where k = 1
--# rows
select z at time zone h::text from m where false
--# rows
select h + g, h - iv * 2 from m where h > iv::time order by 1
--# rows
select interval '1 day' < '25 hours', interval '1 mon' > '30 days', time '00:00' = '24:00', timetz '00:00+00' = '01:00+01', timetz '00:00+00' < '01:00+01'
--# rows
select date '2024-01-01' < timestamptz '2024-01-01 00:00:01+00', timestamp '2024-01-01' = date '2024-01-01', date '5874897-12-31' > timestamp 'infinity', date '5874897-12-31' > timestamptz '294276-12-31 00:00+00'
--# rows
select z::text, z::varchar(10), h::char(5), iv::varchar from m where k = 1
--# rows
select '10:00'::text::time, '10:00+03'::varchar::timetz, '2001-01-01 10:00+03'::text::timestamptz, '1 day'::text::interval
--# rows
select sum(iv) from m
--# rows
select 1 where interval '1 day' * 'NaN'::float8 is null
--# rows
select least(iv, '1 day') from m where false
--# rows ordered
select k, extract(year from g), extract(dow from g), extract(julian from g), extract(epoch from iv), extract(hour from h) from m order by k
--# rows ordered
select k, date_part('month', g), date_part('epoch', z), date_part('minute', iv), date_part('timezone', ht) from m order by k
--# rows
select extract(epoch from h), extract(second from ht), extract(timezone_hour from z) from m where k = 1
--# rows ordered
select extract(week from g), count(*) from m group by extract(week from g) order by 1
--# rows
select k from m where extract(year from g) = 2024
--# rows
select extract('fortnight' from g) from m
--# rows
select extract(hour from g) from m where false
--# rows
select extract(hour from g) from m where k = 1
--# rows
select extract(year from '2024-01-01'::text) from m
--# rows ordered
select k, date_trunc('month', z), date_trunc('hour', iv), date_trunc('week', g) from m where k < 7 order by k
--# rows ordered
select k, date_trunc('day', z, 'Asia/Kolkata') from m where k < 7 order by k
--# rows
select date_trunc('day', z, 'Nowhere/City') from m where k = 4
--# rows
select date_trunc('day', z, 'Nowhere/City') from m where k = 1
--# rows
select date_trunc('week', iv) from m where k = 1
--# rows ordered
select date_trunc('month', g), count(*) from t group by 1 order by 1
--# rows ordered
select k, date_bin('15 minutes', z, timestamptz '2001-01-01') from m order by k
--# rows ordered
select k, age(z, timestamptz '2000-02-28 12:00'), age(timestamp '2024-01-01', g) from m where k in (1, 2, 3) order by k
--# rows
select age(timestamp '2024-03-31', '2024-02-29'), age(date '2023-02-28', date '2024-02-29')
--# rows
select age(current_date) = interval '0', age(current_date::timestamptz) = '0'
--# rows
select make_date(2024, k, 29) from m where k = 2
--# rows
select make_date(2023, k, 29) from m where k = 2
--# rows
select make_date(-44, 3, 15), make_time(8, 15, 23.5), make_timestamp(2013, 7, 15, 8, 15, 23.5)
--# rows
select make_timestamptz(2013, 7, 15, 8, 15, 23.5), make_timestamptz(2013, 7, 15, 8, 15, 23.5, 'America/New_York')
--# rows
select make_time(8, 60, 0)
--# rows
select make_interval()
--# rows
select make_interval(1), make_interval(1, 2, 3), make_interval(days => 10), make_interval(1, secs => 1.5, mins => k) from m where k = 5
--# rows
select make_interval(hours := null)
--# rows
select make_interval(1, years => 2)
--# rows
select make_interval(fortnights => 2)
--# rows
select make_interval(days => 1, days => 2)
--# rows
select make_interval(days => 1, 2)
--# rows
select make_interval(days => 'x'::text)
--# rows
select make_interval(1, 2, 3, 4, 5, 6, 7, 8)
--# rows
select abs(x => 1)
--# rows
select make_date(year => 2024, day => 5, month => 6)
--# rows
select make_date(year => 2024, day => 5)
--# rows
select count(x => 1) from t
--# rows ordered
select to_timestamp(0), to_timestamp(k * 1e8) from m where k < 3 order by 2
--# rows
select now() = current_timestamp, now()::date = current_date, now()::timestamp = localtimestamp, now()::time = localtime, now()::timetz = current_time
--# rows
select current_timestamp(0) = now()::timestamptz(0), localtime(2) = now()::time(2), current_time(9) = now()::timetz(6), transaction_timestamp() = now()
--# rows
select current_date > '2024-01-01', current_time(3) is null, localtimestamp(1) is not null
--# rows ordered
select k from m where z < now() or k = 6 and current_timestamp > '2024-01-01' order by k
--# rows
select date_add(z, '1 mon', 'Europe/Paris'), date_subtract(z, '1 day') from m where k = 1
--# rows
select (g, g + 5) overlaps (date '2024-03-12', interval '1 day'), (h, h) overlaps (time '12:00', time '13:00') from m where k = 1
--# rows ordered
select k, (z, iv) overlaps (timestamptz '2024-01-01', null::timestamptz), (null, h) overlaps (h, interval '1 hour') from m order by k
--# rows
select (date '2020-01-01', null) overlaps (null, null)
--# rows ordered
select (ht, ht) overlaps (timetz '01:00+00', timetz '08:00+00') from m order by k
--# rows
select (g, g, g) overlaps (g, g) from m
--# rows
select uuid_extract_version('c232ab00-9414-11ec-b3c8-9f6bdeced846'), uuid_extract_timestamp('c232ab00-9414-11ec-b3c8-9f6bdeced846'), uuid_extract_version('00000000-0000-0000-0000-000000000000')
--# rows
select max(extract(epoch from z)) from m where isfinite(z)
--# rows ordered
select extract(day from iv) as d, extract(quarter from iv) from m where iv is not null order by 1, 2
--# rows
select pg_catalog.abs('x'::text)
--# rows
select pg_catalog.date_part('day', date '2024-01-05')
--# rows
select array[1, 2, 3], array['a', null, 'b'], array[1.5, 2], array[[1, 2], [3, 4]], array[1, null::int8]
--# rows
select array[]
--# rows
select array[]::int4[], array[]::text[] || 'x'::text, array[array[]::int4[]]
--# rows
select array[1, 'x']
--# rows
select array[1, '2'], array['1', 2.5]
--# rows
select array[true, 1]
--# rows
select array[[1, 2], [3]]
--# rows
select array[[1], array[2.5]], array[array[1], '{2}']
--# rows
select array[1, 2, 300]::int2[], array['1', '2']::int8[], array[1.234, 5.678]::numeric(5,1)[], array['abcdef', 'x']::varchar(3)[]
--# rows
select array['ab', 'c']::char(3)[], '{ab,c}'::char(3)[], array[['ab'], ['c']]::char(1)[]
--# rows
select array[1, 'x']::int4[]
--# rows
select array[1, 2]::bool[]
--# rows
select array[1, 2]::date[]
--# rows
select array[[1, 2], [3, 4]]::text[], cast(array['{1}'] as int4[])
--# rows
select array[[[[[[[1]]]]]]]
--# rows
select '{1,2,3}'::int4[], '{1,2'::int4[]
--# rows
select '{1,x}'::int4[]
--# rows
select '{1,2,3}'::_int4, '{1.25,2}'::_numeric, 'x'::_nope
--# rows
select '{1,2,3}'::int4[3], '{{1,2,3}}'::int4[3][3], '{1}'::integer array, '{1}'::int4 array[5]
--# rows
select null::int4[], null::int4[] is null, '{null}'::int4[] is null
--# rows ordered
select k, a, b, n, v, d from r order by k
--# rows ordered
select k, a[1], a[2], a[0], b[1], n[1], d[1], a[k - 3] from r order by k
--# rows ordered
select k, a[1][2], b[2][1], a[1][2][3], a[null], (a)[1] from r order by k
--# rows ordered
select k, a[1:2], a[:2], a[2:], a[:], a[1:1][2:2], a[2][1:1], a[null:1], a[5:9] from r order by k
--# rows
select (array[1, 2, 3])[2], (array[1, 2, 3])[2:3], ('{1,2,3}'::int4[])[1], ((array[[1, 2], [3, 4]])[1:1])[1][2]
--# rows
select ('{1,2}')[1]
--# rows
select k[1] from r
--# rows
select a['x'] from r
--# rows
select a['1'], a[1.4], a[1::int8] from r where k = 1
--# rows
select a[true] from r
--# rows
select a[1][1][1][1][1][1][1] from r
--# rows
select a[1:1][1][1][1][1][1][1] from r
--# rows
select a.x from r
--# rows
select (a).x from r
--# rows ordered
select k from r where 2 = any (a) order by k
--# rows ordered
select k from r where 2 <> all (a) order by k
--# rows ordered
select k, 2 = any (a), 2 < any (a), 2 >= all (a), 9 = all (a), null = any (a), null = all (a) from r order by k
--# rows ordered
select k, 'a' = any (b), 'a' like any (b), 'B' ilike all (b), k = any (a), k <= all (a) from r order by k
--# rows ordered
select k, 1.5 = any (n), 2 = any (n), 'abc' = any (v), k * 1.0 > all (a), '2024-02-29' = any (d) from r order by k
--# rows ordered
select a from t where a = any (array[1, 3, null, 9]) order by a
--# rows ordered
select a from t where a = any ('{1,3,5}') order by a
--# rows ordered
select a from t where a = some (array[1, 2]) or b = any (array[30.0]) order by a
--# rows ordered
select a from t where a <> all (array[1, 3, 5]) order by a
--# rows ordered
select a from t where a <> all (array[1, 3, null]) order by a
--# rows ordered
select a from t where c = any (array['apple', 'cherry']) order by a
--# rows ordered
select a from t where c <> all ('{apple,cherry}') order by a
--# rows ordered
select a from t where h = any ('{100,42}'::int4[]) order by a
--# rows ordered
select a from t where g = any ('{2024-01-01,1999-12-31}'::timestamp[]) order by a
--# rows ordered
select a from t where g < any (array['2000-01-01', null]::date[]) order by a
--# rows ordered
select a from t where e = any (array[1.5, 'NaN']::float8[]) order by a
--# rows ordered
select a from t where 10 / a = any (array[10, 5]) order by a
--# rows ordered
select a from t where b = any (array(select z from u)) order by a
--# rows
select 1 = any (1)
--# rows
select 1 = any ('{a}')
--# rows
select 1 = any ('{1,2}'::text[])
--# rows
select 1 + any (array[1])
--# rows
select 1 = any (array[[1, 2], [3, 4]]), array[1] = any (array[[1], [2]])
--# rows
select 'a' ~~ any ('{%}'), 'a'::char(3) = any ('{a}'::char(3)[]), 'a'::char(3) = any ('{a,b}'), 'a'::varchar = any ('{a}'::text[])
--# rows
select a from t where a = any (null)
--# rows
select a from t where a = any (null::int4[])
--# rows ordered
select k, k in (1, 2, null), k not in (1, 2), k not in (1, null), a in ('{1,2,3}', '{2}') from r order by k
--# rows ordered
select a from t where c in ('apple', 'date', 'apple') and a not in (1, 2, 3, 4, 5) order by a
--# rows ordered
select r.k, s.k, r.a = s.a, r.a <> s.a, r.a < s.a, r.a <= s.a, r.a > s.a, r.a >= s.a from r, r s where r.k <= s.k order by 1, 2
--# rows ordered
select k from r order by a, k
--# rows ordered
select k from r order by b desc nulls last, k
--# rows ordered
select k from r order by n, v desc, d, k
--# rows ordered
select a, count(*), min(k), max(b), min(b) from r group by a order by a
--# rows ordered
select distinct v from r order by v
--# rows
select min(a), max(a), min(v), max(n), min(d), count(a), count(distinct a), any_value(a) is null from r where k <> 3
--# rows ordered
select x.k, y.k from r x join r y on x.a = y.a order by 1, 2
--# rows ordered
select k from r where a = array[1, 2, 3] order by k
--# rows ordered
select k from r where a is distinct from '{1,2,3}' order by k
--# rows ordered
select k, a from r where a > '{2}' order by k
--# rows
select array[1, 2] = array[1, 2]::int8[]
--# rows
select array[1, 2] = '{1,2}', array['a'] = '{a}', array[1.0] = array[1.00], array['a']::varchar[] = array['a']
--# rows ordered
select k, a || 9, 9 || a, a || a, a || array[8, 7], a || null::int4, a || '{5}' from r where k <> 5 order by k
--# rows
select a || 9 from r where k = 5
--# rows
select a || array[9, 9], array[9, 9] || a, a || a from r where k = 5
--# rows
select a || array[9] from r where k = 5
--# rows
select 1 || array[2.5], array[1] || 2.5, array[1] || array[2.5], array['a'] || 'b', 'a' || array['b'], array['a'] || null
--# rows
select array[1] || 'x'
--# rows
select array[1] || 'x'::text
--# rows
select array[1] || true
--# rows
select null || array[1], array[1] || null::int4[], null::int4[] || null::int4[]
--# rows ordered
select k, a @> '{1}', a <@ '{1,2,3,4}', a && '{2,9}', a @> '{}', b @> array['a'], n @> '{1.50}' from r order by k
--# rows
select array[1, 2] @> array['a']
--# rows
select array[1, 2] @> 1
--# rows
select '{1}' @> '{1}'
--# rows ordered
select k, array_length(a, 1), array_length(a, 2), array_lower(a, 1), array_upper(a, 1), array_ndims(a), array_dims(a), cardinality(a) from r order by k
--# rows ordered
select k, array_to_string(a, ','), array_to_string(b, '|', '?'), array_to_string(d, ' ') from r order by k
--# rows ordered
select k, array_append(b, 'z'), array_prepend('z', b), array_cat(n, '{1}') from r where k <> 5 order by k
--# rows ordered
select k, array_remove(a, 1), array_remove(b, null) from r where k <> 5 order by k
--# rows ordered
select k, array_replace(a, 1, 7), array_replace(a, null, 0), array_position(a, 3), array_positions(a, 1), array_position(b, 'b', 2) from r where k <> 5 order by k
--# rows
select array_remove(a, 1) from r where k = 5
--# rows
select array_position(a, 1) from r where k = 5
--# rows
select array_fill(7, array[2, 3]), array_fill('x'::text, '{2}', '{0}'), array_fill(null::int4, '{1}')
--# rows
select array_fill(1, null)
--# rows
select array_fill(1, array[1, null])
--# rows
select array_fill('x', '{1}')
--# rows
select array_fill(1, array[100000, 100000])
--# rows
select trim_array(array[1, 2, 3], 1), trim_array(array[1, 2, 3], 0), trim_array(array[1, 2, 3], 3)
--# rows
select trim_array(array[1, 2, 3], 4)
--# rows
select string_to_array('a,b,,c', ','), string_to_array('abc', null), string_to_array('', ','), string_to_array('a,b', ''), string_to_array('a,b,,c', ',', ''), string_to_array(null, ',')
--# rows
select width_bucket(5, array[1, 3, 5, 10]), width_bucket(5.5, array[1, 3, 5, 10]), width_bucket(null, array[1]), width_bucket('b'::text, '{a,b,c}')
--# rows
select width_bucket(5, array[[1]])
--# rows
select array_append(array[1], 2.5), array_append(null, 1), array_append(null::int4[], null), array_append('{1}', 'x'::text)
--# rows
select array_append(array[1], 'x')
--# rows
select array_append(1, 2)
--# rows
select array_length('{1}', 1)
--# rows
select array_append(null, null)
--# rows
select array_larger(array[1, 2], array[1, 3]), array_smaller(array[1, 2], array[1, 3])
--# rows
select array_shuffle(array[7, 7]), array_sample(array[7, 7, 7], 2), cardinality(array_shuffle(array[1, 2, 3]))
--# rows
select array_sample(array[7], 2)
--# rows
select a::text, b::text::text[], a::int8[], a::text[]::int4[], n::int4[], d::timestamp[] from r where k = 1
--# rows
select b::int4[] from r where k = 1
--# rows
select a::int4 from r
--# rows
select k::int4[] from r
--# rows
select a::date[] from r
--# rows
select n::numeric(3,1)[], v::text[], '{12.345}'::numeric(4,1)[] from r where k = 7
--# rows
select '{99999}'::numeric(3,1)[]
--# rows
select coalesce(a, '{0}'), case when k = 1 then a else '{}' end, nullif(a, '{1,2,3}') from r where k in (1, 3)
--# rows ordered
select a from r union select '{42}' union select array[1.5::int4] order by 1
--# rows
select concat(a, b), concat_ws('-', k, a), quote_literal(a), format('%s %L', a, b), num_nulls(a, null) from r where k = 1
--# rows
values (array[1, 2]), ('{3}'), (null)
--# rows
select k from r where a[1] = 1 and a[2] is not null and k = 5
--# rows
select x from (select a as x from r where k = 1) q where x[2] = 2
--# rows
select array[k, k + 1], array[a, a] from r where k = 1
--# rows
select array[k, 1 / (k - 1)] from r where k = 1
--# rows
select array[v[1], b[1], 'q'] from r where k = 1
--# rows
select array[date '2024-01-01', '2024-01-02'], array[time '12:00'], array[interval '1 day', '2 hours'], array[true, false], array['\x01'::bytea]
--# rows
select length(array[1])
--# rows
select sum(a) from r
--# rows
select avg(a[1]), sum(a[2] + 1), sum(cardinality(a)) from r
--# rows
select a + 1 from r
--# rows
select a like 'x' from r
--# rows
select -a from r
--# rows
select extract(year from d[1]) from r where k = 1
--# rows
select a from r where a
--# rows
select upper(b[1]) || v[2] from r where k = 1
--# rows ordered
select k, (select u.y from u where u.x = any (r.a) order by u.y limit 1) from r order by k
--# rows ordered
select k from r where exists (select 1 from u where u.x = any (r.a)) order by k
--# rows ordered
select k, a[1] in (select x from u) from r order by k
--# rows ordered
select k from r where 1 / (k - 1) = 1 and k = any ('{2}') order by k
--# rows ordered
select k from r where 1 / (k - 1) < 1 and k <> all ('{1}') order by k
--# rows ordered
select k from r where 1 / (k - 1) = 1 and k in (2, 3, 4, 5, 6, 7, 8, 9, 10, 11) order by k
--# rows ordered
select k from r where 1 / (k - 1) = 1 and k = any ('{2,3,4,5,6,7,8,9,10,11}') order by k
--# rows ordered
select k from r where 1 / (k - 1) = 1 and k = any (array[2, 3, 4, 5, 6, 7, 8, 9, 10, 11]) order by k
--# rows ordered
select k from r where 1 / (k - 1) < 1 and k not in (1, 13, 14, 15, 16, 17, 18, 19, 10, 11) order by k
--# rows ordered
select x from u where 1 / (z - 10) = 0 and z = any ((select array[20])::int[]) order by x
--# rows
select array_agg(a), array_agg(b), array_agg(c) from t
--# rows
select array_agg(a order by a desc), array_agg(a order by b, a), array_agg(b order by b nulls first, a), array_agg(c order by c desc nulls last, a) from t
--# rows
select array_agg(distinct b), array_agg(distinct b order by b desc), array_agg(distinct f), array_agg(distinct d order by d desc nulls last) from t
--# rows
select array_agg(a) from t where false
--# rows
select array_agg(a) filter (where a > 8), string_agg(c, ',') filter (where a > 100) from t
--# rows
select string_agg(c, ',' order by a), string_agg(c, ', ' order by c desc, a), string_agg(c, null order by a), string_agg(null, ',') from t
--# rows
select string_agg(c, a::text order by a) from t
--# rows
select string_agg(distinct c, ','), string_agg(distinct c, ',' order by c desc) from t
--# rows
select string_agg(distinct v, ',' order by v), string_agg(v, '' order by v desc) from s
--# rows
select string_agg(distinct y, x::text), string_agg(distinct y, x::text order by y, x::text), string_agg(distinct y, x::text order by x::text desc, y) from u
--# rows
select string_agg(c::bytea, '\x00'::bytea order by a) from t
--# rows
select string_agg(c, ',' order by 'x', a) from t
--# rows
select sum(e order by a), avg(e order by a desc), sum(b order by c), count(b order by a), min(c order by a) from t where a <> 8
--# rows
select any_value(a order by a desc), any_value(c order by b nulls first, a), any_value(distinct b) from t
--# rows
select max(a order by 1), array_agg(a order by 1, a) from t
--# rows
select array_agg(a order by a) || 7, (array_agg(a order by a))[2], array_length(array_agg(a), 1), cardinality(array_agg(distinct f)) from t
--# rows
select array_agg(a order by a) from (select a from t order by a limit 3) x
--# rows
select array_agg(g order by a), array_agg(d order by a), array_agg(h order by a), array_agg(e order by a) from t where a < 8
--# rows
select array_agg(iv order by k), array_agg(ht order by k), array_agg(z order by k), array_agg(h order by k) from m
--# rows
select array_agg(b::varchar(3) order by a), array_agg(b::text::char(4) order by a) from t
--# rows
select array_agg(a order by k) from r where k in (1, 7)
--# rows
select array_agg(a order by k) from r where k in (1, 2)
--# rows
select array_agg(a order by k) from r where k in (1, 3)
--# rows
select array_agg(a order by k) from r where k in (1, 5)
--# rows
select array_agg(a order by k) from r where k in (1, 6)
--# rows
select array_agg(a order by k) from r where k = 6
--# rows
select array_agg(b order by k desc) from r where k in (1, 7)
--# rows
select array_agg(a) from r where false
--# rows
select count(*) from t having array_agg(a order by a) = '{1,2,3,4,5,6,7,8,9,10}'
--# rows
select array_agg(1 / (a - 1) order by a) from t
--# rows
select array_agg(a order by 1 / (a - 1)) from t
--# rows
select array_agg(null::int), array_agg(1), array_agg('x'::text) from t where a < 3
--# rows
select array(select a from t order by a desc)
--# rows
select array(select a from t where false), array(select b from t order by a), array(select c from t order by c nulls first limit 3)
--# rows
select array(select a from r where k = 1), array(select array[a, b] from t where a < 3 order by a)
--# rows
select array(select a from r where k = 2)
--# rows
select array(select 'x'), array(select null), array(select 1 limit 0)
--# rows
select cardinality(array(select x from u)), 2 = any (array(select x from u)), (array(select x from u where x is not null order by x))[1:2]
--# rows
select a from t where b = any (array(select z from u where z is not null)) order by a
--# rows
select stddev(e order by a), var_pop(distinct a order by a), corr(e, a order by a) from t where a in (1, 2, 3)
--# rows
select corr(distinct e, a), regr_count(distinct e, a) from t where a in (1, 2, 3)
--# rows
select bool_and(f order by a), bit_or(a order by a desc), sum(distinct d order by d) from t
--# rows ordered
select f, array_agg(a order by a) from t group by f order by f
--# rows ordered
select b, string_agg(c, '/' order by a desc), array_agg(distinct f), count(*) from t group by b order by b
--# rows ordered
select b, string_agg(c, a::text order by a), sum(e order by a) filter (where a < 8) from t group by b order by b
--# rows ordered
select b, array_agg(a order by a) filter (where f) from t group by b order by b
--# rows ordered
select b, array_agg(array[a, a + 1] order by a) from t group by b order by b
--# rows ordered
select f, array_agg(distinct b order by b desc nulls first), array_agg(distinct c) from t group by f order by f
--# rows ordered
select y, array_agg(x) from u where y = 'six' group by y order by y
--# rows ordered
select t.b, array_agg(u.y order by u.y) from t join u on t.a = u.x group by t.b order by t.b
--# rows ordered
select array_agg(a order by a) as s from t group by b having count(*) > 1 order by s
--# rows
insert into t (a, b) select '900', '7' returning a, b
--# rows
select concat(variadic array[true,null,false]), concat(variadic null::int[]), concat_ws(null, variadic array[1]), concat_ws(',', variadic null::int[]), concat_ws(',', variadic array[[1,2],[3,null]])
--# rows
select num_nulls(variadic array[[1,null],[null,3]]), num_nonnulls(variadic '{}'::int[]), num_nulls(variadic null::int[])
--# rows
select format('%s %s', variadic null::int[])
--# rows
select format('%s %1$s %2$L', variadic array[1,2]), format('hi', variadic null::int[]), format(null, variadic array[1])
--# rows
select format('%2$*1$s|', variadic array[5, 7]), format('%2$*1$s|', variadic array['5', '7'])
--# rows
select concat_ws('/', variadic array_agg(a order by a desc)), format('%s-%s', variadic array_agg(a order by a)) from t where a < 3
--# rows
select concat_ws(',', variadic array['a','b  ']::char(3)[]), concat(variadic array['2024-01-02'::date]), format('%I %L', variadic array['a b', null])
--# rows
select a, g from t, generate_series(1, 3) g where a < 3 order by a, g
--# rows
select a, n from t left join lateral generate_series(1, a) s(n) on n % 2 = 0 order by a, n
--# rows
select a, count(*) from t, generate_series(1, a) g where g > 1 group by a order by a
--# rows
select k, e, o from r, unnest(a) with ordinality x(e, o) order by k, o
--# rows
select k, p, q, s from r, unnest(a, b, n) u(p, q, s) order by k, p, q, s
--# rows
select k, unnest(b), generate_series(1, 3) from r order by 1, 3, 2
--# rows
select k, i, a[i] from r, generate_subscripts(a, 1) i order by k, i
--# rows
select k, i from r, generate_subscripts(b, 1, true) i order by k, i desc
--# rows
select sum(g), count(*), min(g), max(g) from generate_series(-5, 5000, 7) g
--# rows
select g from generate_series(3, 1, -1) g
--# rows
select g from generate_series(1.5, 3, 0.4) g
--# rows
select g from generate_series(2147483645, 2147483647) g
--# rows
select g from generate_series(9223372036854775806, 9223372036854775807) g
--# rows
select * from generate_series(1, 5, 0)
--# rows
select * from generate_series(1, null)
--# rows
select g from generate_series('2024-01-31'::timestamp, '2024-06-01', '1 month') g
--# rows
select g from generate_series('2024-03-09 12:00+00'::timestamptz, '2024-03-12', '1 day') g
--# rows
select generate_series(1, 2), generate_series(1, 3) order by 2
--# rows
select generate_series(1, generate_series(1, 3)) order by 1
--# rows
select a, generate_series(1, 2) from t order by a, 2 limit 5
--# rows
select distinct generate_series(1, a) % 3 from t where a < 5 order by 1
--# rows
select count(*) from t where a in (select generate_series(2, 5))
--# rows
select count(*) from t where a in (select unnest(a) from r)
--# rows
select a from t where exists (select 1 from generate_series(1, 0)) order by a
--# rows
select (select sum(g) from generate_series(1, 10) g), (select max(x) from unnest(array[3, 9, 4]) x)
--# rows
select x, y from rows from (generate_series(1, 2), unnest(array['a', 'b', 'c'])) as r(x, y) order by y
--# rows
select g, sum(h) from t, generate_series(1, 2) g where a < 6 group by g order by g
--# rows
select x, count(*) from r, string_to_table(array_to_string(b, ','), ',') x group by x order by x
--# rows
select u from upper('abc') u, generate_series(1, 2)
--# rows
select unnest(array[[1, 2], [3, 4]]) + 1
--# rows
select a, x from t, unnest(array[a, b, null]) x where x is null and a < 4 order by a
--# rows
select t.a, s.x from t left join (select k, unnest(a) x from r) s on s.k = t.a order by 1, 2
--# rows
select sum(a) + generate_series(1, 2) from t order by 1
--# rows
select b, generate_series(1, 2) as g, count(*) from t group by b, g order by b, g
--# rows
insert into u select g, 'g' || g, null from generate_series(100, 103) g returning x, y
--# rows
insert into u values (generate_series(200, 201), 'v', unnest(array[7, 8, 9])) returning x, z
--# rows
delete from u using generate_series(1, 2) g where x = g returning x
--# rows
select r.k, x, u.y from r, unnest(a) x join u on u.x = x::int4 order by 1, 2, 3
--# rows
select r.k, e, t.b from r, u join unnest(a) e on u.x = e join t on t.a = e order by 1, 2, 3
--# rows
select r.k, x, g from r cross join (unnest(b) x left join generate_series(1, r.k) g on g = 2) order by 1, 2, 3
--# rows
select r.k, x, t.c from r, unnest(a) as s(x) join (select a as x, c from t) t using (x) order by 1, 2, 3
--# rows
select r.k, x, y from r, u right join unnest(a) q(x) using (x) order by 1, 2, 3
--# rows
select k, unnest(a) from r order by k desc limit 4
--# rows
select c, generate_series(1, 2), a from t order by a + 1 desc, c limit 3
--# rows
select b, count(*), generate_series(1, 2) from t group by b order by count(*) desc, b limit 4
--# rows
select '{"b": [1, 2.50, null], "a": {"c": "x"}, "b": true}'::jsonb, '{"b":  1,"b":2}'::json
--# rows
select '[1, {"a": 2}]'::jsonb = '[1.0,{"a":2.00}]', '{}'::jsonb < '[]', '"b"'::jsonb > '"a"', '[]'::jsonb <> '{}'::jsonb, '1'::jsonb <= '2', '1'::jsonb >= '2'
--# rows
select '{"a": 1, "b": 2}'::jsonb @> '{"b": 2}', '[1, 2]'::jsonb <@ '[2, 1, 3]', '[1, 2]'::jsonb @> '1', '{"a": 1}'::jsonb @> '[]'
--# rows
select '1.5'::jsonb::numeric, '7'::jsonb::int, 'true'::jsonb::bool, '2.5'::jsonb::int8, '1e2'::jsonb::float8, '12.345'::jsonb::numeric(4,1), '3'::jsonb::text || '4'
--# rows
select '"x"'::jsonb::int
--# rows
select '{"a":1}'::json::jsonb, '{"a": 1}'::jsonb::json, '{"a":1}'::text::jsonb, '{"b":1,"a":2}'::jsonb::text, '[1]'::json::varchar(2)
--# rows
select '{"a":}'::jsonb
--# rows
select b::jsonb from (values ('1'), ('{"a"')) v(b)
--# rows ordered
select x::jsonb from (values ('{}'), ('[]'), ('[1]'), ('1'), ('null'), ('true'), ('"a"'), ('{"a":1}'), (null), ('[1,2]'), ('10'), ('2')) v(x) order by 1
--# rows ordered
select x::jsonb, count(*) from (values ('1'), ('1.0'), ('{"a":1,"b":2}'), ('{"b":2,"a":1}'), (null), (null), ('2')) v(x) group by 1 order by 1
--# rows
select count(distinct x::jsonb) from (values ('1'), ('1.0'), ('{"a":1,"b":2}'), ('{"b":2,"a":1}'), (null), ('2')) v(x)
--# rows ordered
select a.x, b.y from (values ('1'::jsonb), ('[1]'), ('"q"')) a(x) join (values ('1.00'::jsonb), ('"q"'), ('{}')) b(y) on a.x = b.y order by 1
--# rows
select '1'::jsonb in ('1.0', '2'), '3'::jsonb = any ('{1,2}'::jsonb[]), nullif('1'::jsonb, '1.0'), coalesce(null::json, '[1]'), case when true then '1'::jsonb else '2' end
--# rows
select array['1'::jsonb, '{"a": "b c"}'], array_append('{1}'::jsonb[], '"x"'), array_agg(x::jsonb) from (values ('1'), (null)) v(x)
--# rows
select '1'::jsonb is distinct from '1.0', '1'::jsonb between '0' and '2', concat('{"a":  1}'::json, '{"a":  1}'::jsonb), quote_literal('"a"'::jsonb), format('%s', '[1, 2]'::jsonb)
--# rows
select jsonb_contains('{"a": 1}', '{}'), jsonb_contained('{}', '{"a": 1}')
--# rows
select array_position('{1}'::json[], '1')
--# rows
select array_position('{}'::json[], '1'), array_position('{1}'::json[], null), array_remove('{}'::json[], '1')
--# rows
select array_positions('{1}'::json[], '1')
--# rows
select array_remove('{1}'::json[], '1')
--# rows
select array_replace('{1}'::json[], '1', '2')
--# rows
select '{1}'::json[] @> '{1}'
--# rows
select '{}'::json[] <@ '{}'
--# rows
select '{1}'::json[] && '{1}'
--# rows
select max(x) from (values ('{1}'::json[]), ('{2}')) v(x)
--# rows
select min(x) from (values ('{1}'::json[]), ('{2}')) v(x)
--# rows
select max(x), min(x) from (values ('{1}'::json[]), (null)) v(x)
--# rows
select array_append('{1}'::json[], '2'), '{1}'::json[] || '[2]'::json, array_length('{1,2}'::json[], 1), ('{1,2}'::json[])[2]
--# rows
select '1e-400'::jsonb::numeric(5,2), '0.00000000000000000000000000000000000000000'::jsonb::numeric(5,2), '1e-400'::numeric::numeric(5,2)
--# rows
select jsonb_pretty('{"a": [1, {"b": []}, "x"], "c": {}, "d": [[2], null]}'), jsonb_pretty('1'), jsonb_pretty('[]'), jsonb_pretty(null)
--# rows
select x -> 'a', x ->> 'b', x #> '{a,1}', x #>> array['b', y] from (values ('{"a": [1, {"c": 2}], "b": {"k": "v"}}'::jsonb, 'k'), ('{"a": [3, null], "b": "s"}', 'z'), ('[]', 'k'), (null, 'k')) v(x, y)
--# rows
select x -> 'a', x ->> 'b', x #> '{a,1}', x #>> array['b', y] from (values ('{"a": [1, {"c": 2}], "b": {"k": "v"}}'::json, 'k'), ('{"a": [3, null], "b": "s"}', 'z'), ('[]', 'k'), (null, 'k')) v(x, y)
--# rows
select jsonb_extract_path(x, y), jsonb_extract_path_text(x, y, z), jsonb_extract_path(x, variadic array[y, null]) from (values ('{"a": [1, 2]}'::jsonb, 'a', '1'), ('{"b": 1}', 'a', '0'), ('{"a": {"0": "x"}}', 'a', '0')) v(x, y, z)
--# rows
select x ->> 'g', count(*), sum((x -> 'n')::int) from (values ('{"g": "p", "n": 1}'::jsonb), ('{"g": "q", "n": 2}'), ('{"g": "p", "n": 3}')) v(x) group by x ->> 'g' order by 1
--# rows
select x from (values ('{"a": 1}'::jsonb), ('["a", "b"]'), ('"a"'), ('{"b": {"a": 1}}')) v(x) where x ? 'a' and not x ?& '{b}' and x ?| array['z', 'a'] order by x
--# rows
select x, '{"a": 1, "c": 2}'::jsonb ? any (x) from (values (array['b', 'c']), ('{b}'), ('{}'), ('{b,null}')) v(x)
--# rows
select x || y, y || x, x - 'a', x - 0 from (values ('["a", 1]'::jsonb, '{"a": 1}'::jsonb), ('[]', '2'), (null, '{}')) v(x, y)
--# rows
select x || '{"b": 9, "c": null}', x - array['a', 'zz'], x #- array['b', y], jsonb_strip_nulls(x) from (values ('{"a": 1, "b": {"k": null, "l": 2}}'::jsonb, 'k'), ('{"b": [1, 2, 3]}', '-1'), ('{}', 'z')) v(x, y)
--# rows
select '[1]'::jsonb - '1'::text, '["1", 1]'::jsonb - '1'
--# rows
select '{"a": 1}'::jsonb - 0
--# rows
select '1'::jsonb - 'a'
--# rows
select '1'::jsonb - array['a']
--# rows
select '1'::jsonb #- '{a}'
--# rows
select '1'::jsonb #- '{{a}}'
--# rows
select '[1]'::jsonb #- '{a}'
--# rows
select '{"a": [1]}'::jsonb #- '{a,b}'
--# rows
select jsonb_set(x, '{a,0}', to_x, y) from (values ('{"a": [1, 2]}'::jsonb, '"n"'::jsonb, true), ('{"a": {"b": 1}}', '{}', true), ('{"a": {}}', '[1]', false), ('{"a": []}', '1', null)) v(x, to_x, y)
--# rows
select jsonb_set('{"a": 1}', array['a', null], '1')
--# rows
select jsonb_set('{"a": 1}', array[null]::text[], '1')
--# rows
select jsonb_set('1', '{a}', '1')
--# rows
select jsonb_set('[1]', '{x}', '1')
--# rows
select jsonb_insert('{"a": 1}', '{a}', '2')
--# rows
select jsonb_insert('{"a": [1, 2]}', '{a,0}', '9'), jsonb_insert('{"a": [1, 2]}', '{a,-1}', '9', true), jsonb_insert('{}', '{a}', '{"b": 1}'), jsonb_insert('[]', '{5}', 'null')
--# rows
select jsonb_set_lax('{"a": 1, "b": 2}', '{b}', null), jsonb_set_lax('{"a": 1, "b": 2}', '{b}', null, true, 'delete_key'), jsonb_set_lax('{"a": 1}', '{b}', null, false), jsonb_set_lax('{"a": 1}', '{b}', null, null_value_treatment => 'return_target'), jsonb_set_lax('{"a": 1}', '{b}', '3', null)
--# rows
select jsonb_set_lax('{"a": 1}', '{b}', null, true, 'raise_exception')
--# rows
select jsonb_set_lax('{"a": 1}', '{b}', null, true, 'no_such')
--# rows
select jsonb_set_lax('{"a": 1}', '{b}', null, true, null)
--# rows
select json_strip_nulls('{"a" : null, "b" : [ null, {"c":null,"d" : 1.50} ], "\u0061":"\"\n"}'), json_strip_nulls(' null '), json_strip_nulls(null)
--# rows
select json_object('{a,1,b,null}'), json_object('{{a,1},{b,2}}'), json_object('{a,b,"c\"d"}', '{1,null,"x y"}'), json_object('{}'), json_object('{}', '{}')
--# rows
select jsonb_object('{a,1,b,null,a,3}'), jsonb_object('{{b,1},{a,2}}'), jsonb_object('{b,a}', '{1,2}'), jsonb_object('{}')
--# rows
select json_object('{a}')
--# rows
select json_object('{{a},{b}}')
--# rows
select jsonb_object('{a,b}', '{1}')
--# rows
select jsonb_object('{null}', '{1}')
--# rows
select json_object('{{a,b}}', '{{1,2}}')
--# rows
select json_object(array[y, x]), jsonb_object(array[x], array[y]) from (values ('p', 'q'), ('r', null)) v(y, x) where x is not null
--# rows
select a, c ~ '^a', c !~ 'an', c ~* 'AP', c !~* '^B' from t
--# rows
select a from t where c ~ '(.)\1'
--# rows
select a from t where c ~ '^(apple|banana)$' or c ~* 'E$'
--# rows
select c similar to 'a%', c not similar to '%(an|pp)%', c similar to '_{5}' from t
--# rows
select 'a%b' like 'a!%b' escape '!', 'axb' like 'a!%b' escape '!', 'A_' not ilike 'a#_' escape '#', 'a\b' like 'a\b' escape ''
--# rows
select 'abc' like lower('AB%'), 'abc' ilike upper('ab') || '%', 'abc' not like substr('xa%', 2) escape '!'
--# rows
select 'abc' similar to 'a#%' escape '#', 'a%' similar to 'a#%' escape '#', 'abc' similar to 'abc' escape null, 'abc' like 'abc' escape null
--# rows
select substring('foobar' from 'o(.)b'), substring('foobar' from 'z'), substring('foobar' similar '%#"o_b#"%' escape '#'), substring('abcdefg' similar 'a*#"%#"g*x' escape '#'), substring('foobar', '#"%#"', null)
--# rows
select a, regexp_replace(c, '[aeiou]', '<\&>', 'g'), regexp_replace(c, '(.)(.)', '\2\1'), regexp_replace(c, 'a', 'X', 2), regexp_replace(c, 'a', 'X', 1, 2), regexp_replace(c, 'A', 'X', 1, 0, 'i') from t
--# rows
select a, regexp_count(c, 'a'), regexp_instr(c, '[pn]', 1, 2), regexp_instr(c, '(a)(.)', 1, 1, 1, 'i', 2), regexp_like(c, 'AN', 'i'), regexp_substr(c, '.a', 2), regexp_substr(c, '(.)a', 1, 1, 'i', 1) from t
--# rows
select a, regexp_match(c, '(a)(z)?'), regexp_match(c, 'an'), (regexp_match(c, '(.)(.)'))[2], regexp_split_to_array(c, 'a'), regexp_split_to_array(c, '') from t
--# rows
select 'abc' ~ any (array['x', '^a']), 'abc' !~ all (array['x', '^a']), 'abc' ~* any ('{B}'), null ~ any (array['x']), 'abc' ~ any (null)
--# rows
select 'ab '::char(5) ~ '^ab *$', 'ab'::char(5) ~ 'b   $', 'ab'::varchar ~* 'B$', 'ab'::char(5) similar to 'ab'
--# rows
select c ~ (case when a > 2 then 'a' else 'e$' end) from t
--# rows
select a from t where c ~ '('
--# rows
select a from t where c ~ 'a**'
--# rows
select a from t where c like 'x' escape 'ab'
--# rows
select a from t where c similar to 'x' escape 'ab'
--# rows
select a from t where c similar to '#"a#"b#"' escape '#'
--# rows
select regexp_replace(c, 'a', 'b', '2') from t where a = 1
--# rows
select regexp_match(c, 'a', 'g') from t where a = 1
--# rows
select a from t where a < 3 and c ~ c
--# rows
select a, m from t, regexp_matches(c, '(.)(p|n)?', 'g') m where a in (1, 2, 5) order by a, m
--# rows
select a, regexp_matches(c, 'an') from t order by a
--# rows
select a, (regexp_matches(c, '(a)(z)?', 'gi'))[1] as x, (regexp_matches(c, '.', 'g'))[1] as y from t where a < 5 order by a, x, y
--# rows
select w, count(*) from t, regexp_split_to_table(c, '[aeiou]') w group by w order by w
--# rows
select regexp_split_to_table('a,b;;c', '[,;]'), regexp_split_to_table('xAyaz', 'a', 'i') order by 1, 2
--# rows
select x, o from regexp_split_to_table('the fox', '\s*') with ordinality s(x, o) order by o
--# rows
select regexp_split_to_table('', 'a'), regexp_split_to_table('ab', '$'), regexp_split_to_table('ab', '') order by 3
--# rows
select * from regexp_matches(null, 'a'), regexp_split_to_table('a', null)
--# rows
select count(*), max(length(m[1])) from regexp_matches(repeat('abc ', 150), '\w+', 'g') m
--# rows
select count(*), min(x), max(x) from regexp_split_to_table(repeat('abc,', 5000), ',') x
--# rows
select regexp_split_to_table('abc', 'b', 'g')
--# rows
select regexp_matches('abc', '(', 'g')
--# rows
select * from regexp_matches('abc', 'b', 'y')
--# rows
select m from regexp_matches('foobarbequebaz', '(?=(b.))', 'g') m limit 2
--# rows
select date('2024-02-29'), text(1.50), text(true), float8('1.5'), int4('12'), bool('t'), "numeric"('1.25'), uuid('a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'), bytea('ab'), text('a'::varchar), int8('7'), timestamptz('2024-01-01 00:00+00'), pg_catalog.int2('3'), int4(1.5), bool(0), float4(2), int8(2.5::float8)
--# rows
select int4('x')
--# rows
select int4(date '2024-01-01')
--# rows
select bool(1.5)
--# rows
select b'101', B'', x'1Fa', b'1' || x'f', bit '101', varbit '101', bit(3) '101', bit varying(5) '101'
--# rows
select b'102'
--# rows
select x'1g'
--# rows
select bit(3) '10'
--# rows
select '10'::bit, '1011'::bit(3), '1011'::varbit(2), '10'::bit(4), '10'::varbit(4), '10'::"bit"
--# rows
select 5::bit(8), 5::bit, -5::int8::bit(70), 44::bit(3), 5::"bit"
--# rows
select 5::int2::bit(8)
--# rows
select 5::varbit(8)
--# rows
select b'101'::int4, b'101'::int8, int4(b'11'), int8(b'11'), x'ffffffff'::int4, "bit"(5, 4), "bit"(b'101', 2, true)
--# rows
select x'fffffffff'::int4
--# rows
select b'101'::text, b'101'::varchar(2), b'101'::varbit::bit, text(b'101'), '101'::text::bit(5), ('x' || 'f')::bit(3)
--# rows
select b'101'::int2
--# rows
select ~b'101', b'101' & b'110', b'101' | b'010', b'101' # b'110', b'101' << 1, b'101' >> 1, b'101' << -1, b'101' || b'11'
--# rows
select b'101' & b'11'
--# rows
select b'101' # b'11'
--# rows
select b'101' | '11'
--# rows
select b'101' & '110', b'101'::varbit & b'110'::varbit, b'101'::varbit = b'101', b'101' < b'1010', '10' > b'1'
--# rows
select length(b'1010'), bit_length(b'1010'), octet_length(x'fff'), bit_count(b'1011'), length(b'1010'::varbit)
--# rows
select get_bit(b'1010', 1), set_bit(b'1010', 1, 1), get_bit(b'1010'::varbit, 0)
--# rows
select get_bit(b'1010', 4)
--# rows
select set_bit(b'1010', 0, 2)
--# rows
select substring(b'110010' from 2 for 3), substring(b'110010' from 3), substring(b'110010' for 2), substr('1', 1)
--# rows
select substring(b'110010' from 2 for -3)
--# rows
select overlay(b'110010' placing b'000' from 2), overlay(b'110010' placing b'1' from 2 for 4), position(b'01' in b'110010')
--# rows
select overlay(b'110010' placing b'000' from 0)
--# rows
select "position"(b'110', b'10'), "overlay"(b'111', b'0', 2, 0), "substring"(b'111', 2, 1)
--# rows
select bit_and(b), bit_or(b), bit_xor(b), count(distinct b) from (values (b'1010'), (b'0110'), (null), (b'1010')) v(b)
--# rows
select bit_and(b), bit_xor(b), any_value(b) from (values (b'1010'::varbit)) v(b)
--# rows
select bit_or(b) from (values (b'1010'), (b'01')) v(b)
--# rows
select bit_and(b), bit_or(b), bit_xor(b) from (values (b'1')) v(b) where false
--# rows
select n, bit_and(b), bit_or(b), bit_xor(b) from (values (1, b'1010'), (2, b'0110'), (1, b'0011'), (3, null)) v(n, b) group by n order by n
--# rows
select min(b'101')
--# rows
select sum(b'101')
--# rows
select b, count(*) from (values (b'0'), (b'00'), (b''), (b'1'), (b'0'), (b'000000000'), (b'10000000'), (b'100000000'), (null)) v(b) group by b order by b
--# rows
select b from (values (b'0'), (b'00'), (b''), (b'1'), (b'01'), (b'000000000'), (b'10000000'), (null)) v(b) where b < b'1' and b <> b'00' order by b desc nulls last
--# rows
select a.b, c.b from (values (b'0'), (b'00'), (b'1')) a(b) join (values (b'0'::varbit), (b'1'), (b'000')) c(b) on a.b = c.b order by 1
--# rows
select b in (b'0', b'1'), b between b'0' and b'01', coalesce(b, b'1'), b is distinct from b'0', nullif(b, b'0') from (values (b'0'), (b'01'), (null)) v(b)
--# rows
select array[b'1', b'01'], array['1']::bit(3)[], '{101,x1f}'::varbit[], '{101,x1f}'::bit(4)[], b'1' = any('{0,1}'::bit[]), array[b'1'] || b'0'
--# rows
select array_agg(b order by b), string_agg(b::text, ',' order by b desc) from (values (b'0'), (b'00'), (b'')) v(b)
--# rows
select case when true then b'1' else b'01'::varbit end
--# rows
select b'101' = 5
--# rows
select b'101' + 1
--# rows
select b'1' < 1.5
--# rows
select cast(b'101' as bit(5)), cast(b'10111' as bit varying(3)), cast(null as bit(3)), null::varbit
--# rows
select '1'::bit(0)
--# rows
select '1'::bit(83886081)
--# rows
select '1'::varbit(0)
--# rows
select '1'::varbit(83886081)
--# rows
select '1'::bit(1, 2)
--# rows
select '1'::varbit(1, 2)
--# rows
select 'b1'::varbit || 'x1', '1' || b'0', b'0' || '1'::text
--# rows
select '12'::varbit
--# rows
select length(format('%*s', (repeat('0', 1100000) || '101')::varbit, 'x')), length(format('%*s', repeat('0', 1100000)::varbit, 'x')), format('%*s', '0101'::bit(4), 'x')
--# rows
select '$1,234.56'::money, '-1'::money, 5::money, 5::int8::money, 5::int2::money, 12.345::money, 12.345::money::numeric, 12.345::money::numeric(5,1), money '3'
--# rows
select m, m + '1', m - '$1'::money, m * 2, 2 * m, m / 2, m * 1.5::float8, m / 3::real, m / '2'::money, cash_words(m) from (values ('100.50'::money), ('-3'), (null)) v(m) order by m
--# rows
select 12.5::numeric * '1'::money
--# rows
select '1'::money * 1.5
--# rows
select '1'::money + 1
--# rows
select -'1'::money
--# rows
select '1'::money::int4
--# rows
select 1.5::float8::money
--# rows
select '1'::money / 0
--# rows
select '1'::money / 0::float8
--# rows
select '1'::money / '0'::money
--# rows
select 'x'::money
--# rows
select '92233720368547758.08'::money
--# rows
select 92233720368547759::money
--# rows
select '92233720368547758.07'::money + '0.01'
--# rows
select sum(m), min(m), max(m), any_value('1'::money), count(distinct m), array_agg(m order by m desc) from (values ('100.50'::money), ('-3'), (null), ('-3')) v(m)
--# rows
select avg('1'::money)
--# rows
select g % 2, sum(g::money), max(g::money) from generate_series(1, 5) g group by 1 order by 1
--# rows
select sum(m) from (values ('92233720368547758.07'::money), ('0.01')) v(m)
--# rows
select m from (values ('2'::money), ('10'), ('-1')) v(m) where m > '0' and m between '1' and '5' and m <> '3' and m in ('2', '4') order by m
--# rows
select array['1'::money, '2.5'], '{1,"$1,000.00"}'::money[], coalesce(null, '1'::money), money('5'), money(5), '5'::money::text, format('%s', '5'::money), to_json('5'::money), concat('5'::money)
--# rows
select '1'::money = 1
--# rows
select cashlarger('1', '2'), '1'::money < '2', 7.005::numeric::money, (-7.005)::money, '1'::money::float8
--# rows
select 'xg'::bit(4)
--# rows
select '{5,6,null}'::int[]::bit(4)[], (select array[5, 3])::bit(4)[], array[5, 6]::int8[]::bit(4)[]::int4[], (select array[5, -3]::int8[])::bit(70)[], '{5,3}'::int[]::"bit"[], '{5,3}'::int[]::bit[]
--# rows
select a::bit(4)[] from (values (array[5, 3]), (null), ('{}'::int[])) v(a)
--# rows
select array_agg(g)::bit(4)[], array_agg(g)::bit(4)[]::bit(6)[] from generate_series(1, 3) g
--# rows
select array_agg(g::text)::bit(4)[] from generate_series(1, 3) g
--# rows
select '{101,1}'::varbit[]::bit(4)[], (select array[b'101', b'1'])::bit(2)[]
--# rows
select '{5}'::int2[]::bit(4)[]
--# rows
select unnest('{1,01}'::varbit[]) b order by b
--# rows
select '-ffffffffffffffff:0:0:0:0:0'::macaddr
--# rows
select '-ffffffffffffffffffffff:0:0:0:0:0'::macaddr
--# rows
select _int4('{1}'::int8[])
--# rows
select text(array[true]), _text('{a}'), float4(7::int2)
--# rows
select inet('10.1.2.3/8'), cidr('10.0.0.0/8'), inet('::1'::text), text('1.2.3.4'::inet), text('1.2.3.4'::cidr), macaddr8('08002b010203'), macaddr('08002b010203'::text)
--# rows
select cidr('10.1.2.3/8')
--# rows
select inet(1)
--# rows
select _int4('{1,2}'), text(array[1,2]), "varchar"(12), bpchar('ab')
--# rows
select "varchar"(c) || '.', text(a), bpchar(c) from t
--# rows
select text(true) || text(null::bool) is null, '[' || text('ab  '::char(4)) || ']'
--# rows
select network(i), count(*), min(i), max(i) from (values ('10.1.2.3/8'::inet), ('10.0.0.1/8'), ('::1'), ('10.0.0.1/16'), (null)) v(i) group by network(i) order by network(i)
--# rows
select i, m from (values ('10.1.2.3/8'::inet, '08:00:2b:01:02:03'::macaddr), ('10.0.0.1/8', null), ('::1', 'ff:ff:ff:ff:ff:ff'), ('9.0.0.0/8', '00:00:00:00:00:01')) v(i, m) where i << '10.0.0.0/7' or m > '80:00:00:00:00:00' order by i desc
--# rows
select a.i, b.c from (values ('10.1.2.3/8'::inet), ('10.0.0.0/8'), ('::1')) a(i) left join (values ('10.0.0.0/8'::cidr), ('::/0')) b(c) on a.i = b.c or a.i <<= b.c and b.c = '::/0' order by 1, 2
--# rows
select i in ('10.0.0.1', '10.0.0.0/8'), i between '10.0.0.0/8' and '10.0.0.255', coalesce(i, '1.1.1.1'), i::text, i::cidr from (values ('10.0.0.0/8'::inet), ('10.0.0.1'), (null)) v(i)
--# rows
select '10.1.2.3/8'::inet::cidr, '10.0.0.0/8'::cidr::inet, '08002b010203'::macaddr::macaddr8, '08002bfffe010203'::macaddr8::macaddr, '10.0.0.0/8'::cidr = '10.0.0.0/8'::inet
--# rows
select '08002b0102030405'::macaddr8::macaddr
--# rows
select '10.0.0.1'::inet + 9223372036854775807
--# rows
select '10.0.0.1'::inet = '08:00:2b:01:02:03'::macaddr
--# rows
select json_agg(i order by i, t), json_agg(t order by i, t), json_agg(n order by i, t), json_agg(j order by i, t) from (values (1, 'a', 1.5, '[1]'::jsonb), (2, null, null, null), (3, 'c"', 'NaN'::numeric, '{"k": null}'), (3, 'a', 0, 'null')) v(i, t, n, j)
--# rows
select jsonb_agg(i order by i, t), jsonb_agg(t order by i, t), jsonb_agg(n order by i, t), jsonb_agg(j order by i, t) from (values (1, 'a', 1.5, '[1]'::jsonb), (2, null, null, null), (3, 'c"', 'NaN'::numeric, '{"k": null}'), (3, 'a', 0, 'null')) v(i, t, n, j)
--# rows
select json_agg_strict(t order by i, t), jsonb_agg_strict(t order by i, t), jsonb_agg_strict(j order by i, t) from (values (1, 'a', 1.5, '[1]'::jsonb), (2, null, null, null), (3, 'c"', 'NaN'::numeric, '{"k": null}'), (3, 'a', 0, 'null')) v(i, t, n, j)
--# rows
select json_object_agg(i, t order by i, t), jsonb_object_agg(i, t order by i, t), json_object_agg(coalesce(t, 'x'), j order by i, t) from (values (1, 'a', 1.5, '[1]'::jsonb), (2, null, null, null), (3, 'c"', 'NaN'::numeric, '{"k": null}'), (3, 'a', 0, 'null')) v(i, t, n, j)
--# rows
select json_object_agg_strict(i, t order by i, t), jsonb_object_agg_strict(i, j order by i, t), jsonb_object_agg_strict(i, t order by i, t desc) from (values (1, 'a', 1.5, '[1]'::jsonb), (2, null, null, null), (3, 'c"', 'NaN'::numeric, '{"k": null}'), (3, 'a', 0, 'null')) v(i, t, n, j)
--# rows
select json_object_agg(t, i order by i) from (values (1, 'a', 1.5, '[1]'::jsonb), (2, null, null, null), (3, 'c"', 'NaN'::numeric, '{"k": null}'), (3, 'a', 0, 'null')) v(i, t, n, j)
--# rows
select jsonb_object_agg(t, i order by i) from (values (1, 'a', 1.5, '[1]'::jsonb), (2, null, null, null), (3, 'c"', 'NaN'::numeric, '{"k": null}'), (3, 'a', 0, 'null')) v(i, t, n, j)
--# rows
select json_object_agg_unique(i, t order by i, t) from (values (1, 'a', 1.5, '[1]'::jsonb), (2, null, null, null), (3, 'c"', 'NaN'::numeric, '{"k": null}'), (3, 'a', 0, 'null')) v(i, t, n, j)
--# rows
select jsonb_object_agg_unique(i, t order by i, t) from (values (1, 'a', 1.5, '[1]'::jsonb), (2, null, null, null), (3, 'c"', 'NaN'::numeric, '{"k": null}'), (3, 'a', 0, 'null')) v(i, t, n, j)
--# rows
select json_object_agg_unique(i, t order by i, t), json_object_agg_unique_strict(i, t order by i, t), jsonb_object_agg_unique(i, j order by i, t), jsonb_object_agg_unique_strict(i, j order by i, t) from (values (1, 'a', 1.5, '[1]'::jsonb), (2, null, null, null), (3, 'c"', 'NaN'::numeric, '{"k": null}'), (3, 'a', 0, 'null')) v(i, t, n, j) where i < 3 or t = 'a'
--# rows
select json_object_agg_unique_strict(x, y) from (values ('a', null), ('b', 1), ('a', 2)) v(x, y)
--# rows
select jsonb_object_agg_unique_strict(x, y) from (values ('a', null), ('b', 1), ('a', 2)) v(x, y)
--# rows
select json_object_agg_strict(x, y), jsonb_object_agg_strict(x, y) from (values (null, null::int)) v(x, y)
--# rows
select json_object_agg(array[x], 1) from (values (1)) v(x)
--# rows
select jsonb_object_agg(x, 1) from (values ('1'::jsonb)) v(x)
--# rows
select json_agg(x order by x), jsonb_agg(x order by x), json_agg_strict(x order by x) from (values (array[1, 2]), (null), (array[3]), ('{}')) v(x)
--# rows
select json_agg(x), jsonb_agg(x), json_object_agg(x, x), jsonb_object_agg(x, x), json_agg_strict(x) from (values (1)) v(x) where false
--# rows
select json_agg_strict(x), jsonb_agg_strict(x), json_object_agg_strict(1, x), jsonb_object_agg_strict(1, x) from (values (null::int)) v(x)
--# rows
select i, json_agg(t order by t) filter (where t is not null), jsonb_object_agg(i, n order by t) from (values (1, 'a', 1.5, '[1]'::jsonb), (2, null, null, null), (3, 'c"', 'NaN'::numeric, '{"k": null}'), (3, 'a', 0, 'null')) v(i, t, n, j) group by i order by i
--# rows
select json_agg(distinct x order by x desc), jsonb_agg(distinct x) from (values (1), (2), (1), (null)) v(x)
--# rows
select json_object_agg(d, d), jsonb_object_agg(b, d), json_object_agg(b, u) from (values (date '2020-01-02', true, 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'::uuid)) v(d, b, u)
--# rows
select to_json(x), to_jsonb(x), json_build_object('x', x, x, 'x'), jsonb_build_array(x, x + 1) from (values (1), (2), (null)) v(x) where x is not null
--# rows
select json_build_object('a', x) from (values (null::text), ('b')) v(x)
--# rows
select json_build_object(x, 1) from (values (null::text)) v(x)
--# rows
select jsonb_build_object('b', 1, x, 1) from (values (null::text)) v(x)
--# rows
select json_build_object('a')
--# rows
select jsonb_build_object('a', 1, 'b')
--# rows
select jsonb_build_object('{1}'::int[], 1)
--# rows
select json_build_array(variadic null::text[]), jsonb_build_object(variadic null::int[]), json_build_object(variadic '{}'::text[]), jsonb_build_object(variadic '{{a,b},{c,d}}'::text[])
--# rows
select array_to_json(x), array_to_json(x, true), to_jsonb(x) from (values (array[[1, 2], [3, 4]]), ('{}'), (null), ('{5,null}')) v(x)
--# rows
select jsonb_build_object('a', jsonb_build_object('b', json_agg(x)), 'c', count(*)) from (values (1), (2)) v(x)
--# rows
select i, j['a'], j['a']['b'][-1], j['a']['b']['1'], j['a']['b'][7], j[1], j[1][0], j[0]['a'] from (values (1, '{"a": {"b": [1, null, "x"]}, "k": "v", "1": 2}'::jsonb), (2, '[{"a": 7}, [3, 4]]'), (3, null), (4, '5'), (5, 'null'), (0, '{}')) v(i, j) order by i
--# rows
select i, j[i], j[i::text], j[i][i - 1], j[null], j['a'][null::int], j[''] from (values (1, '{"a": {"b": [1, null, "x"]}, "k": "v", "1": 2}'::jsonb), (2, '[{"a": 7}, [3, 4]]'), (3, null), (4, '5'), (5, 'null'), (0, '{}')) v(i, j) order by i
--# rows
select i from (values (1, '{"a": {"b": [1, null, "x"]}, "k": "v", "1": 2}'::jsonb), (2, '[{"a": 7}, [3, 4]]'), (3, null), (4, '5'), (5, 'null'), (0, '{}')) v(i, j) where j['a']['b'][0] = '1' or j[1][1] = '4' order by i
--# rows
select j['k'], count(*) from (values (1, '{"a": {"b": [1, null, "x"]}, "k": "v", "1": 2}'::jsonb), (2, '[{"a": 7}, [3, 4]]'), (3, null), (4, '5'), (5, 'null'), (0, '{}')) v(i, j) group by j['k'] order by 2
--# rows
select ('{"a": 1}'::jsonb)['a'], ('[1]'::jsonb)[-1], ('[1]'::jsonb)[-2], ('[1]'::jsonb)['99999999999'], ('"s"'::jsonb)[0]
--# rows
select '$.a[*]?(@>1)'::jsonpath, 'strict $'::jsonpath::text, ('$."b c"'::text)::jsonpath, null::jsonpath, '$.type()'::jsonpath::varchar(5)
--# rows
select x::jsonpath from (values ('$ . a'), (null), ('1+ 2'), ('lax $')) v(x)
--# rows
select x::jsonpath from (values ('$'), ('$.')) v(x)
--# rows
select array['$ .a'::jsonpath, null, '1 + 1'], '{$.a,"$ ? (@ == \"b, c\")"}'::jsonpath[]
--# rows
select to_json('$ . a'::jsonpath), jsonb_build_array('$ . a'::jsonpath, 1), json_build_object('$ . b'::jsonpath, 2), to_jsonb(array['$ .a'::jsonpath])
--# rows
select 'p' || '$ .a'::jsonpath, format('%s', '$ .a'::jsonpath), concat('$ .a'::jsonpath, 1), string_agg(x::text, ',') from (values ('$ .b'::jsonpath)) v(x)
--# rows
select count(x), array_agg(x) from (values ('$ .b'::jsonpath), (null), ('$')) v(x)
--# rows
select to_json('10.0.0.1'::inet), to_jsonb('10.0.0.0/8'::cidr), jsonb_build_object('::1'::inet, '08:00:2b:01:02:03'::macaddr), array_to_json(array['08:00:2b:01:02:03:04:05'::macaddr8])
--# rows
select jsonb_agg(i order by i), json_object_agg(i, m order by i) from (values ('10.1.2.3/8'::inet, '08:00:2b:01:02:03'::macaddr), ('::1', null)) v(i, m)
--# rows
select '{"a": [1, 2, 3]}'::jsonb @? '$.a[*] ? (@ > 2)', '{"a": [1, 2, 3]}'::jsonb @@ '$.a[*] > 5', '[1]' @? 'strict $.a'
--# rows
select jsonb_path_query('[1, 2, 3]', '$[*] ? (@ > $x)', '{"x": 1}'), jsonb_path_exists('[1]', '$[*]')
--# rows
select * from jsonb_path_query('[1, {"a": 2}]', '$[*]') with ordinality v(x, n)
--# rows
select i, x from (values (1, '[1, 2]'::jsonb), (2, null), (3, '[]'), (4, '[5]')) v(i, j), jsonb_path_query(j, '$[*]', silent => true) x order by 1, 2
--# rows
select i from (values (1, '{"a": 1, "b": "x"}'::jsonb), (2, null), (3, '{"a": 2}'), (4, '{"b": "xy"}')) v(i, j) where j @? '$ ? (@.a == 1 || @.b starts with "x")' order by i
--# rows
select jsonb_path_query_array(j, p::jsonpath) from (values ('[1, 2]'::jsonb, '$[0]'), ('[3]', '$'), ('{"a": 4}', '$.a'), (null, '$')) v(j, p)
--# rows
select jsonb_path_query('[1]', 'strict $.a')
--# rows
select jsonb_path_query('[1]', '$', '[]')
--# rows
select jsonb_path_query_first('1', '$nope')
--# rows
select jsonb_path_match('1', '$', silent => true)
--# rows
select jsonb_path_match('true', '$')
--# rows
select jsonb_path_match('null', '$')
--# rows
select jsonb_path_match('1', '$')
--# rows
select n, n::text || '!', length(n), upper(n), n = 'b', n < 'b'::text, 'b'::text >= n, n like 'a%', n ~ '^[ab]' from (values ('a'::name), ('b'), (null), ('')) v(n) order by n
--# rows
select repeat('x', 70)::name, repeat('é', 40)::varchar::name, (repeat('a', 60) || '   b')::char(70)::name || '|', 'abc'::name::varchar(2), 'abc'::name::char(5) || '|'
--# rows
select n::name, count(*), max(n::name), min(n::name) from (values ('a'), ('b'), ('a'), (repeat('c', 80))) v(n) group by 1 order by 1
--# rows
select n::name from (values ('a'), ('b'), (null)) v(n) where n::name in ('a', 'c') or n::name is null order by 1 nulls first
--# rows
select n ~* 'A', n !~ 'a', n !~* 'A', n !~~ 'a', n ~~* 'A', n !~~* 'A', n <> 'a'::name, n >= 'a'::name from (values ('a'::name), ('b')) v(n)
--# rows
select a.n, b.t from (values ('a'::name), ('b')) a(n) join (values ('b'::text), ('c')) b(t) on a.n = b.t
--# rows
select array_agg(n order by n desc), array['x'::name, 'y'], '{a,"b c"}'::name[], to_json('x'::name), concat('x'::name, 1), format('%I', 'A b'::name), coalesce(null, 'q'::name) from (values ('a'::name), ('b')) v(n)
--# rows
select greatest('a'::name, 'b'), greatest(B'01', B'1'), least('$1'::money, '-2'), nullif('a'::name, 'a'), case when true then 'x'::name else 'y' end
--# rows
select c, c::text, c::int, c = 'a', c < 'b', c > ' ', c::varchar, c::char(3) || '|' from (values ('a'::"char"), ('\377'), (''), ('abc'), ('\101'), (null)) v(c) order by c
--# rows
select 'xyz'::text::"char", '\200'::text::"char", ''::text::"char", 65::"char", (-1)::"char", 127::"char"::int, 'x'::name::text::"char"
--# rows
select 128::"char"
--# rows
select n::"char" from (values (1), (-129)) v(n)
--# rows
select array['a'::"char", '\377'], '{a,b}'::"char"[], array_agg(c order by c), count(distinct c), to_json('a'::"char") from (values ('a'::"char"), ('b'), ('a')) v(c)
--# rows
select c, count(*) from (values ('a'::"char"), ('\200'), ('a'), ('')) v(c) group by c order by c desc
--# rows
select convert_from('\x636166c3a9', 'UTF8'), convert_from('\x636166e9', 'latin1'), convert_from('\x6162', 'sql_ascii'), convert_to('café', 'ISO-8859-1'), convert_to('é', 'unicode'), convert_to('é', 'SQL_ASCII'), convert('\xe9ff61', 'LATIN1', 'UTF8'), convert('\xc3a961', 'UTF8', 'LATIN1')
--# rows
select length('\xc3a961'::bytea, 'UTF8'), length('\xc3a961'::bytea, 'LATIN1'), getdatabaseencoding(), length(''::bytea, 'UTF8')
--# rows
select convert_from('\x61ff62', 'UTF8')
--# rows
select convert_from('\x61e282', 'UTF8')
--# rows
select convert_from('\x6100', 'LATIN1')
--# rows
select convert_to('a€', 'LATIN1')
--# rows
select convert_from('\xe9', 'SQL_ASCII')
--# rows
select convert_from('\x61', 'nope')
--# rows
select convert_to('a', 'nope')
--# rows
select length('\x61'::bytea, 'nope')
--# rows
select x, x like 'a\_%', x like '%\%', x like 'a\\b', x like '%\\%c%', x like '\a%\c', x like '%\_\_%', x not like '\%%', x like 'a_\_' from (values ('a_b'), ('a%'), ('a\b'), ('%'), ('a__'), ('ab\xc'), (''), (null), ('abc')) v(x) order by x
--# rows
select x like 'ab\' from (values ('ab'), ('abc')) v(x)
--# rows
select x like 'b\' from (values ('ab'), ('a')) v(x)
--# rows
select text(n), text('\377'::"char"), length(n::text), text(null::name) from (values ('a'::name), (repeat('b', 70))) v(n) order by 1
--# rows
select true::name, '{t,f}'::bool[]::name[], x::name, true::varchar from (values (true), (false)) v(x) order by 3
--# rows
select '1'::money in (1, 2)
--# rows
select '1'::money in ('1', '2'), 'a'::name in ('b', 'a'::text), 1 in (2, 1.0), x in ('1', '2'::money) from (values ('2'::money)) v(x)
--# rows
select 0.12345678901234567890123456789012345678::money, 1.2345678901234567890123456789012345678::money, 1.005::money, (-1.005)::money, 1.5::numeric::money, 1e16::numeric::money, 0.1::money, '-0.004999'::numeric::money, 92233720368547758.07::money
--# rows
select x like 'a%%b', x like '%%', x like '%%%b%%', x like '%%\%%%' from (values ('ab'), (''), ('a%b'), ('b')) v(x)
--# rows
select 1e17::numeric::money
--# rows
select 'NaN'::numeric::money
--# rows
select repeat('a', 1100) like repeat('a', n) || '%', repeat('a', 1100) like repeat('a', n) || '%b', repeat('ab', 600) like repeat('%b', n / 2) || '%' from (values (1022), (1023), (1024), (1025)) v(n)
--# rows
select '1.1.1.1'::cidr in ('1', '1.1.1.1'::cidr), 'a'::varchar in ('b', 'a'::varchar), 'a'::varchar not in ('b', 'a'::varchar, null)
--# rows
select x in ('1', '1.5', y) from (values (1, 1.5)) v(x, y)
--# rows
select x, y, x in (1, 2, y), x not in (1, 2, y), x in (y), x in (y, 1), x in (y, y + 1), x in (7, 1.0, y, null), 3 in (x, y) from (values (1, 5), (3, 3), (4, 3), (6, 5), (null, 3), (3, null)) v(x, y) order by 1, 2
--# rows
select jsonb_path_query('["2017-03-10", "12:34:56", "2017-03-10 12:34:56.7", "2017-03-10T12:34:56+03:30"]', '$[*].datetime()')
--# rows
select jsonb_path_query('"2017-03-10 12:34:56"', '$.datetime().type()')
--# rows
select jsonb_path_query('"10.03.2017 12:34"', '$.datetime("dd.mm.yyyy HH24:MI")')
--# rows
select jsonb_path_query('"10.03.2017 12:34"', '$.datetime("dd.mm.yyyy")')
--# rows
select jsonb_path_query('"10.03.2017 12:34"', '$.datetime("dd_mm")', silent => true)
--# rows
select jsonb_path_query_array('["2017-03-10", "2017-03-11", "2017-03-12 01:00:00"]', '$[*].datetime() ? (@ >= "2017-03-11".date())')
--# rows
select jsonb_path_query('"2017-03-10 12:34:56+03"', '$.timestamp()')
--# rows
select jsonb_path_query_tz('"2017-03-10 12:34:56+03"', '$.timestamp()')
--# rows
select jsonb_path_query_first_tz('"2017-03-10"', '$.timestamp_tz()'), jsonb_path_query_array_tz('"2017-03-10"', '$.timestamp_tz(2)')
--# rows
select jsonb_path_exists_tz('"2017-03-10"', '$.date() ? (@ < "2017-03-10 12:00:00+00".datetime())')
--# rows
select jsonb_path_match_tz('"2017-03-10"', '$.date() < "2017-03-10 12:00:00+00".datetime()')
--# rows
select jsonb_path_match('"2017-03-10"', '$.date() < "2017-03-10 12:00:00+00".datetime()', silent => true)
--# rows
select * from json_each('{"a": 1, "b": [1, {"c": 2}], "a": null, "\u00e9": "x\ny"}')
--# rows
select * from json_each_text('{"a": 1, "b": [1, {"c": 2}], "a": null, "\u00e9": "x\ny"}')
--# rows
select * from jsonb_each('{"a": 1, "b": [1, {"c": 2}], "a": null, "\u00e9": "x\ny"}')
--# rows
select key, value || '!' from jsonb_each_text('{"b": [1, {"c": 2}], "a": null, "\u00e9": "x\ny"}')
--# rows
select * from json_array_elements('[1, "a\tb", null, [2, 3], {"a" : 1.50}]')
--# rows
select * from json_array_elements_text('[1, "a\tb", null, [2, 3], {"a" : 1.50}]')
--# rows
select value from jsonb_array_elements('[1, "a\tb", null, [2, 3], {"a" : 1.50}]')
--# rows
select v from jsonb_array_elements_text('[1, "a\tb", null, [2, 3], {"a" : 1.50}]') as v
--# rows
select v, v.value, v -> 'a' from jsonb_array_elements('[{"a": 1}, {"b": 2}]') v
--# rows
select v ->> 'a' as a, count(*) from json_array_elements('[{"a": 1}, {"a": 2}, {"a": 1}]') v group by v ->> 'a' order by a
--# rows
select x, n from jsonb_array_elements('[5, 6]') with ordinality v(x, n)
--# rows
select value, ordinality from jsonb_array_elements('[5, 6]') with ordinality v
--# rows
select v from jsonb_array_elements('[5, 6]') with ordinality v
--# rows
select v from jsonb_each('{"a": 1}') v
--# rows
select k, v from jsonb_each('{"b": 1, "a": 2}') as e(k, v) order by k
--# rows
select k, value from jsonb_each('{"b": 1, "a": 2}') as e(k) order by k
--# rows
select e.* from json_each_text('{"b": 1, "a": 2}') e
--# rows
select json_object_keys, json_object_keys from json_object_keys('{"b": 1, "a": {"c": 1}, "b": 2}')
--# rows
select k from jsonb_object_keys('{"bb": 1, "a": {"c": 1}, "b": 2}') k
--# rows
select json_array_elements('[1, [2], null]'), jsonb_array_elements_text('["a", null]')
--# rows
select jsonb_object_keys('{"bb": 1, "a": 2}') as k, json_object_keys('{}')
--# rows
select a, k from t, jsonb_object_keys(jsonb_build_object(c, a, 'z', b)) k where a in (1, 6) order by 1, 2
--# rows
select a, key, value from t left join lateral json_each_text(json_build_object('a', a, 'b', b)) on value <> '10' where a < 5 order by 1, 2
--# rows
select a, e.value from t, jsonb_array_elements(to_jsonb(array[a, b])) e order by 1, 2
--# rows
select a, (select x from json_array_elements(json_build_array(a, b)) x limit 1) from t order by 1
--# rows
select a, (select sum(x::int4) from jsonb_array_elements_text(jsonb_build_array(a, b)) x) from t where a < 7 order by 1
--# rows
select a from t where exists (select 1 from jsonb_each_text(jsonb_build_object('x', b)) x where x.value = '20') order by a
--# rows
select x.key, y.value from jsonb_each('{"a": [1, 2], "b": [3]}') x, jsonb_array_elements(x.value) y order by 1, 2
--# rows
select * from rows from (json_each('{"a": 1}'), json_array_elements('[1, 2]'), jsonb_object_keys('{"q": 1}')) as r
--# rows
select * from jsonb_each(null), generate_series(1, 2)
--# rows
select * from generate_series(1, 2) g left join json_array_elements(null) v on true
--# rows
select from_json from jsonb_array_elements_text(from_json => '["a"]') as t(from_json)
--# rows
select json_each('{"a": 1}')
--# rows
select jsonb_each_text('{"a": 1}')
--# rows
select * from lower(jsonb_array_elements_text('["A"]'))
--# rows
select * from json_each('[1]')
--# rows
select * from json_each_text('1')
--# rows
select * from jsonb_each('[1]')
--# rows
select * from jsonb_each_text('1')
--# rows
select * from json_array_elements('{"a": 1}')
--# rows
select * from json_array_elements_text('"a"')
--# rows
select * from jsonb_array_elements('{"a": 1}')
--# rows
select * from jsonb_array_elements_text('"a"')
--# rows
select json_object_keys('[1]')
--# rows
select json_object_keys('1')
--# rows
select jsonb_object_keys('[1]')
--# rows
select jsonb_object_keys('1')
--# rows
select a from t where jsonb_array_elements('[1]') = '1'
--# rows
select count(json_array_elements('[1]')) from t
--# rows
select v ->> 'k' as v, sum((v ->> 'n')::int4) from jsonb_array_elements('[{"k": "a", "n": 1}, {"k": "a", "n": 2}]') v group by v
--# rows
select v.value ->> 'k' as v, count(*) from json_array_elements('[{"k": "a"}, {"k": "a"}, {"k": "b"}]') v group by v order by v
--# rows
select g % 2 as g, count(*) from generate_series(1, 4) g(x) group by g
--# rows
select g % 2 as g, count(*) from generate_series(1, 4) g group by g
--# rows
select v, count(*) from jsonb_array_elements('[1, 2, 1]') v group by v order by v
--# rows
select (select y || '' as a from u where x = 1 group by a) from t where a < 3
--# rows
select x + 1 as value, count(*) from generate_series(1, 2) x, json_array_elements_text('["a"]') y, json_array_elements_text('["b"]') z group by value
--# rows
select x.value, v from jsonb_each('{"a": 1}') x, jsonb_array_elements('[1, 2]') v order by x.value, v desc
--# rows
select w from jsonb_array_elements('[[1], [2]]') v full join jsonb_array_elements(v) w on true
--# rows
select w from jsonb_array_elements('[[1], [2]]') v right join jsonb_array_elements(v) w on true
--# rows
select w from (jsonb_array_elements('[[1]]') v cross join (select '[1]'::jsonb as v) z) full join jsonb_array_elements(v) w on true
--# rows
select * from json_to_record('{"a": 1, "b": "x", "c": [1, "2", null], "d": {"e": [1.50]}}') as x(a int, b text, c int[], d json, f date)
--# rows
select * from jsonb_to_record('{"a": 1, "b": "x", "c": [1, "2", null], "d": {"e": [1.50]}}') as x(a int, b text, c int[], d json, f date)
--# rows
select * from json_to_recordset('[{"a": 1, "b": "x"}, {"b": "y\n", "a": "2"}, {}, {"a": null, "a": 3, "B": 1}]') as x(a int, b text)
--# rows
select * from jsonb_to_recordset('[{"a": 1, "b": "x"}, {"b": "y\n", "a": "2"}, {}, {"a": null, "a": 3, "B": 1}]') as x(a int, "B" text)
--# rows
select * from json_to_record(null) as x(a int, b text)
--# rows
select * from jsonb_to_recordset(null) as x(a int, b text)
--# rows
select count(*) from jsonb_to_record(null) as x(a int)
--# rows
select * from rows from (json_to_recordset('[{"a": 1}, {"a": 2}]') as (a int), jsonb_to_record('{"b": true}') as (b bool), generate_series(1, 3)) with ordinality as x(p, q)
--# rows
select t.a, x.c from t, lateral json_to_record(json_build_object('c', t.a, 'd', t.b)) as x(c numeric(5,1), d text) order by 1, 2
--# rows
select t.a, x.c from t left join lateral json_to_recordset(json_build_array(json_build_object('c', t.a))) as x(c int) on x.c < 3 order by 1, 2
--# rows
select x.b, count(*), sum(x.a) from jsonb_to_recordset('[{"a": 1, "b": "p"}, {"a": 2, "b": "q"}, {"a": 3, "b": "p"}]') x(a int, b text) group by x.b order by x.b
--# rows
select (select sum(a) from json_to_recordset('[{"a": 1}, {"a": 2}]') as x(a int))
--# rows
select * from json_to_record('{"a": [[1, 2], [3, 4]], "b": "{5,6}", "c": ["x", "yz"]}') as x(a int[], b int[], c varchar(2)[])
--# rows
select * from json_to_record('{"a": "{\"k\": 1}", "b": "{\"k\": 1}"}') as x(a json, b jsonb)
--# rows
select * from json_to_record('[1]') as x(a int)
--# rows
select * from jsonb_to_record('1') as x(a int)
--# rows
select * from json_to_recordset('{}') as x(a int)
--# rows
select * from json_to_recordset('1') as x(a int)
--# rows
select * from jsonb_to_recordset('{}') as x(a int)
--# rows
select * from json_to_recordset('[{}, 1]') as x(a int)
--# rows
select * from jsonb_to_recordset('[{}, [1]]') as x(a int)
--# rows
select * from json_to_record('{"a": 5}') as x(a int[])
--# rows
select * from json_to_record('{"a": [[1], 5]}') as x(a int[])
--# rows
select * from json_to_record('{"a": [[1], [2, 3]]}') as x(a int[])
--# rows
select * from json_to_record('{"a": "abc"}') as x(a varchar(2))
--# rows
select * from json_to_record('{"a": "abc"}') as x(a int)
--# rows
select * from json_to_record('{"a": 99.99}') as x(a numeric(3,1))
--# rows
select * from json_to_record('{"a": 9999}') as x(a numeric(3,1))
--# rows
select x.a from (values (1, '{"a": 1, "b": "x"}'::json), (2, '{"a": 2, "b": 3}'), (3, '{"b": "y", "a": "q"}')) r(i, d), json_to_record(d) x(a int, b text)
--# rows
select * from json_to_record('{"c11": 11, "u11": 0, "c10": 10, "u10": 0, "c9": 9, "u9": 0, "c8": 8, "u8": 0, "c7": 7, "u7": 0, "c6": 6, "u6": 0, "c5": 5, "u5": 0, "c4": 4, "u4": 0, "c3": 3, "u3": 0, "c2": 2, "u2": 0, "c1": 1, "u1": 0, "c0": 0, "u0": 0}') x(c0 int, c1 int, c2 int, c3 int, c4 int, c5 int, c6 int, c7 int, c8 int, c9 int, c10 int, c11 int)
--# rows
select * from jsonb_to_record('{"c5": 5, "u5": 0, "c3": 3, "u3": 0, "c9": 9, "u9": 0, "c1": 1, "u1": 0, "c0": 0, "u0": 0, "c11": 11, "u11": 0, "c2": 2, "u2": 0, "c4": 4, "u4": 0, "c10": 10, "u10": 0, "c6": 6, "u6": 0, "c8": 8, "u8": 0, "c7": 7, "u7": 0}') x(c0 int, c1 int, c2 int, c3 int, c4 int, c5 int, c6 int, c7 int, c8 int, c9 int, c10 int, c11 int)
--# rows
select * from json_to_record('{"c5": 5, "u5": 0, "c3": 3, "u3": 0, "c9": 9, "u9": 0, "c1": 1, "u1": 0, "c0": 0, "u0": 0, "c11": 11, "u11": 0, "c2": 2, "u2": 0, "c4": 4, "u4": 0, "c10": 10, "u10": 0, "c6": 6, "u6": 0, "c8": 8, "u8": 0, "c7": 7, "u7": 0}') x(c0 int, c1 int, c2 int, c3 int, c4 int, c5 int, c6 int, c7 int, c8 int, c9 int, c10 int, c11 int)
--# rows
select count(*), sum(a), max(b) from json_to_recordset((select ('[' || string_agg('{"b": "' || g || '", "a": ' || g || '}', ',') || ']')::json from generate_series(1, 3000) g)) x(a int, b varchar(4))

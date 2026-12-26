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
select a, k from t join s on h = k
--# rows
select a, x from t left join u on h + 1 = x::int8 * 101
--# rows
select a, k, v from t join s on c = v or c = v || 'pple'
--# rows
select a, k, v from t left join s on left(c, 1) = v
--# rows
select a, x, y from t join u on upper(left(c, 1)) = upper(right(y, 1))
--# rows
select a, x from t join u on b / 10 = x and d > 0
--# rows
select a, x from t join u on a + x = 4
--# rows
select t1.a, t2.a from t t1 join t t2 on t1.e = t2.d::float8
--# rows
select t1.a, t2.a from t t1 join t t2 on t1.d = t2.e::numeric(10, 2) where t2.a in (1, 6, 9)
--# rows
select a from t where h in (select z * 10 from u)
--# rows
select a from t where not exists (select 1 from u where x::int8 = h or x * 100 = h)
--# rows
select a from t where exists (select 1 from u where x * 100 = h)
--# rows
select a, x from t join u on coalesce(b, -1) = coalesce(x, -1)
--# rows
select a, x from t join u on 10 / x = a
--# rows
select a, x from t join u on a / (x - x) = z
--# rows
select t.a, t2.a, x from t join t t2 on t.a = t2.a join u on t.a + t2.a = x * 2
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
--# rows
select d, extract(doy from d), extract(century from d), extract(millennium from d), extract(decade from d), date_trunc('century', d), date_trunc('millennium', d), date_trunc('decade', d), date_trunc('quarter', d) from (values ('2000-03-01'::timestamp), ('1900-03-01'), ('2100-12-31'), ('2024-12-31'), ('0001-03-01'), ('0001-03-01 BC'), ('0101-03-01 BC'), ('0100-12-31 BC'), ('1001-01-01 BC'), ('1000-06-01 BC'), ('0005-03-01 BC'), ('2001-01-01'), ('2000-12-31')) v(d) order by d
--# rows
select date_trunc(repeat('é', 40), now())
--# rows
select date_trunc(repeat('x', 63) || 'é', now())
--# rows
select extract('é' from interval '1 day')
--# rows
select date_part(repeat('ab', 40), date '2024-01-01')
--# rows
select date_part('year' || repeat('é', 30) || 'x', time '01:00')
--# rows
select v, justify_interval(v), justify_days(v), justify_hours(v) from (values ('2147483640 days 240:00'::interval), ('-2147483640 days -240:00'), ('1 mon -1:00'), ('-1 mon 1:00'), ('1 mon'), ('-1 mon'), ('1 mon -30 days'), ('-1 mon 30 days'), ('1 mon -29 days'), ('-2 mons 31 days -1:00'), ('0 days 25:00'), ('30 days -24:00'), ('-30 days 24:00'), ('1 mon -1 day -24:00'), ('29 days 24:00'), ('-29 days -24:00'), ('infinity')) v(v)
--# rows
select justify_interval('2147483647 days 24:00'), justify_interval('2147483647 mons 29 days 24:00')
--# rows
select interval '1' year, interval '1' month, interval '1' day, interval '1' hour, interval '1' minute, interval '1' second, interval '1-2' year to month, interval '3 4' day to hour, interval '3 4:05' day to minute, interval '1 2:03:04.5678' day to second(2), interval '1:02' hour to minute, interval '1:02' minute to second, interval '1:02:03' hour to second, interval '12:34' minute to second(0)
--# rows
select interval '5' day to hour, interval '5' day to second, interval '5' hour to second, interval '5' minute to second, interval '5' year to month, interval '5' hour to minute, interval '5' day to minute
--# rows
select x::interval(0), x::interval(1), x::interval(3), x::interval(6), x::interval year, x::interval month, x::interval day, x::interval hour, x::interval minute, x::interval year to month, x::interval day to hour, x::interval hour to minute from (values ('1 year 2 mons 3 days 04:05:06.500500'::interval), ('-1 year -2 mons -3 days -04:05:06.500500'), ('-0.5 s'), ('0.5 s'), ('1.0005 s'), ('-1.0005 s'), ('59.9999995 s'), ('infinity')) v(x)
--# rows
select x * 0, x * -1, x / 3, x * 0.1, x / -0.7, x * 1.5 from (values ('1 mon'::interval), ('1 day'), ('-1 mon 1 day -1 s'), ('31 days 23:59:59.999999'), ('0.000001 s'), ('100 years')) v(x)
--# rows
select interval 'infinity' * -2, interval '-infinity' / -3, interval '1 day' * 'infinity', interval '-1 day' * 'infinity', interval '-1 day' * '-infinity', interval '1 day' / 'infinity'
--# rows
select interval '0' * 'infinity'
--# rows
select interval '1 mon -30 days' * 'infinity'
--# rows
select interval 'infinity' * 0
--# rows
select interval '2147483647 mons' * 1.1
--# rows
select interval '2147483647 days' / 0.9
--# rows
select interval '2562047788:00:54.775807' * 2
--# rows
select t < z, t = z, t > z, z < t, d < z, d = z, z >= d from (values ('4714-11-24 00:00 BC'::timestamp, '4714-11-24 00:00+00 BC'::timestamptz, '4714-11-24 BC'::date), ('294276-12-31 23:59:59.999999', 'infinity', '5874897-12-31'), ('-infinity', '-infinity', '-infinity'), ('infinity', '294276-12-31 23:59:59.999999+00', 'infinity'), ('2000-01-01', '2000-01-01 00:00+00', '1999-12-31')) v(t, z, d)
--# rows
select (a, b) overlaps (c, d), (a, b - a) overlaps (c, d), (a, b) overlaps (d, c) from (values ('2024-01-01'::timestamp, '2024-01-02'::timestamp, '2024-01-02'::timestamp, '2024-01-03'::timestamp), ('2024-01-01', '2024-01-01', '2024-01-01', '2024-01-01'), ('2024-01-02', '2024-01-01', '2024-01-01', '2024-01-01'), ('2024-01-01', null, '2024-01-01', '2024-01-05'), (null, '2024-01-03', '2024-01-01', '2024-01-05'), ('2024-01-03', '2024-01-04', null, '2024-01-03')) v(a, b, c, d)
--# rows
select age(a, b), age(b, a) from (values ('2024-03-31'::timestamp, '2024-02-29'::timestamp), ('2024-03-01', '2024-02-01'), ('2024-03-01 00:00:00.1', '2023-12-31 23:59:59.9'), ('2023-01-01', '2024-02-29 12:00'), ('2024-05-31', '2024-05-31'), ('infinity', '2024-05-31'), ('2024-05-31', '-infinity')) v(a, b)
--# rows
select age('infinity'::timestamp, 'infinity'::timestamp)
--# rows
select to_timestamp(x), make_timestamp(2024, 2, 29, 23, 59, 59.9999995), make_time(23, 59, 60), make_interval(secs => x) from (values (0::float8), (-1.5), (1e9 + 0.0000005), (1234567890.123456)) v(x)
--# rows
select to_timestamp('nan')
--# rows
select to_timestamp(9224318016000)
--# rows
select to_timestamp('infinity'), to_timestamp('-infinity')
--# rows
select to_timestamp(-210866803200), to_timestamp(9224318015999)
--# rows
select make_date(2023, 2, 29)
--# rows
select make_date(y, m, d) from (values (2024, 2, 29), (-1, 1, 31), (2100, 2, 28), (-5, 2, 29), (2024, 4, 30)) v(y, m, d)
--# rows
select make_date(0, 1, 1)
--# rows
select make_date(2024, 4, 31)
--# rows
select 'J2451545 04:05'::timestamp, '2024-01-01 T040506'::timestamp, '2024-01-01 t 040506'::timestamp, 'J2451545.25'::timestamp, 'J 2451545'::timestamp, '2024.060'::date, '040506 2024-01-02'::timestamp, '2024-01-02 0405'::timestamp, '20240102 040506'::timestamp, '20240102T040506.789'::timestamp, '2024-01-02 04:05 BC'::timestamp
--# rows
select '04:05:06 on'::time, '040506'::time, '0405'::time, '040506.789+08'::timetz, '040506-08'::timetz, '2024-01-02 040506-08'::timetz, 'T040506'::time, 't 0405'::time, '12:00 am'::time, '12:00 pm'::time, '1:00 pm'::time
--# rows
select '13:00 pm'::time
--# rows
select 'j 12 04:05'::time
--# rows
select 'julian'::timestamp
--# rows
select 't 04:05'::time
--# rows
select 'J2451545.x'::timestamp
--# rows
select 'J-1'::timestamp
--# rows
select '2024-01-02 J5 04:05'::timestamp
--# rows
select '1.5 04:05'::time
--# rows
select '123.5 04:05'::time
--# rows
select '2024-01-02 h 04 m 05'::timestamp
--# rows
select width_bucket(x, -1.7e308, 1.7e308, 4), width_bucket(x, 1.7e308, -1.7e308, 7), width_bucket(x, 0::float8, 10, 5), width_bucket(x, 10::float8, 0, 5), width_bucket(x, 1::float8, 1 + 3e-16, 10) from (values (0::float8), (-1.7e308), (1.7e308), (1e308), (-9e307), (5), (9.999999999999999), (10), (-0.1), (3.3), ('infinity'), ('-infinity')) v(x)
--# rows
select width_bucket(0::float8, 0, 1, 2147483647), width_bucket(0.999999999999::float8, 0, 1, 2147483647)
--# rows
select width_bucket(1::float8, 0, 1, 2147483647)
--# rows
select sind(x), cosd(x), tand(x), cotd(x) from (values (0::float8), (-0.0), (15), (30), (45), (60), (75), (90), (135), (180), (225), (270), (315), (359), (-45), (-135), (-200), (720), (1e-3)) v(x)
--# rows
select n, pg_size_pretty(n), pg_size_pretty(n::numeric), pg_size_pretty(-n), pg_size_pretty(-n::numeric) from (values (0::int8), (1), (10239), (10240), (10241), (10751), (10752), (10485247), (10485248), (10485760), (10736893951), (10736893952), (10994579406847), (10994579406848), (11258449312612351), (11258449312612352), (9223372036854775807)) v(n)
--# rows
select pg_size_pretty(-9223372036854775808), pg_size_pretty(0.5), pg_size_pretty(-0.5), pg_size_pretty(10239.9), pg_size_pretty(-10240), pg_size_pretty(12345678901234567890123::numeric)
--# rows
select lcm(a, b), gcd(a, b), lcm(a::numeric, b::numeric), gcd(a::numeric, b::numeric), lcm(a::int8, b::int8) from (values (0, 5), (5, 0), (0, 0), (12, -18), (-4, 6), (7, 7), (1.5, 0.35), (0.0, 2.50)) v(a, b) where a = trunc(a)
--# rows
select encode(repeat('abcdefgh', n)::bytea, 'base64'), decode(encode(repeat('abcdefgh', n)::bytea, 'base64'), 'base64') = repeat('abcdefgh', n)::bytea, encode(repeat('ü\\', n)::bytea, 'escape'), encode(repeat('xy', n)::bytea, 'hex') from generate_series(0, 21) g(n)
--# rows
select decode(e'YWJj\nZG Vm\tZw\r==', 'base64'), decode('6 1 62' || e'\t63\n', 'hex'), decode('a\\b\101', 'escape')
--# rows
select set_bit('\xf00f'::bytea, n, b), get_bit('\xf00f'::bytea, n), set_byte('\x0102'::bytea, (n % 2)::int, 300 + b), get_byte('\x01ff'::bytea, (n % 2)::int) from generate_series(0::int8, 15) g(n), (values (0), (1)) v(b)
--# rows
select position(b in a), strpos(a, b), replace(a, b, 'XX'), split_part(a, b, 1), split_part(a, b, 2), split_part(a, b, -1), split_part(a, b, -2), split_part(a, b, -9) from (values ('abcabc', 'bc'), ('abcabc', 'c'), ('abcabc', 'abcabcd'), ('abcabc', ''), ('', 'a'), ('', ''), ('aaaa', 'aa'), ('éaé', 'é'), ('ab', 'ab')) v(a, b) where b <> '' or true
--# rows
select btrim(a, b), ltrim(a, b), rtrim(a, b), translate(a, b, 'xyz'), translate(a, b, ''), lpad(a, 12, b), rpad(a, 12, b), lpad(a, 3, b), rpad(a, 3, b), lpad(a, 7, b), rpad(a, 0, b), lpad(a, -1, b) from (values ('abcabc', 'ab'), ('ééaé', 'é'), ('ééaé', 'éa'), ('abc', ''), ('', 'ab'), ('  x ', ' '), ('日本語', '日語'), ('aéa', 'a'), ('日本語', 'é')) v(a, b)
--# rows
select chr(n), ascii(chr(n)) from (values (1), (127), (128), (2047), (2048), (65535), (65536), (1114111)) v(n)
--# rows
select chr(1114112)
--# rows
select chr(-1)
--# rows
select chr(55296)
--# rows
select format('%s|%I|%L|%10s|%-10s|%3$s', a, b, c), format('%L %L %L %s', n, n::int8, n::int2, n), format('%s %L', array[a, b], array[n]), format('%s', a::char(6)) from (values ('x y', 'x y', 'it''s', 1), ('', 'tab', null, -5), ('é', 'Ü', 'a\b', 0)) v(a, b, c, n)
--# rows
select format('%1$s %s %s', variadic array['a'::char(3), 'b', null]), format('%2$L %1$I', variadic array[1, 2]), format('%s %s', variadic '{t,f}'::bool[]), format('%s,%s', variadic '{"{1,2}"}'::text[] || 'z'::text)
--# rows
select concat(n, n::int8, n::int2, n::numeric, t, t::char(4), b), concat_ws(',', n, n::int8, t::char(4), b, null, d), concat_ws(t, n, b) from (values (1, 'ab', true, '2024-01-02'::date), (-2147483648, null, false, null), (null, '', null, '0001-01-01 BC')) v(n, t, b, d)
--# rows
select array_agg(i order by k), array_agg(i::int2 order by k), array_agg(i::int8 order by k), array_agg(i::float4 / 4 order by k), array_agg(i::float8 / 3 order by k), array_agg(i::numeric / 4 order by k), array_agg(i > 1 order by k), array_agg(i::oid order by k), array_agg(i::text order by k), array_agg('2024-01-01'::date + i order by k), array_agg(make_interval(days => i) order by k) from (values (1, 3), (2, 1), (3, 2)) v(k, i)
--# rows
select array_agg(i order by k), array_agg(i::int2 order by k), array_agg(i::int8 order by k), array_agg(i::float8 / 3 order by k), array_agg(i::text order by k), array_agg(i::oid order by k) from (values (1, 3), (2, null), (3, 2)) v(k, i)
--# rows
select g, array_agg(a order by k) from (values (1, 1, array[1, 2]), (1, 2, array[3, 4]), (2, 3, '[5:6]={7,8}'), (2, 4, '[5:6]={9,null}'), (3, 5, array[[1], [2]]), (3, 6, array[[3], [4]])) v(g, k, a) group by g order by g
--# rows
select array_agg(a) from (values (array[1, 2]), (array[3])) v(a)
--# rows
select array_agg(a) from (values (array[1, 2]), ('[0:1]={3,4}')) v(a)
--# rows
select array_agg(a) from (values ('{}'::int[])) v(a)
--# rows
select array_agg(a) from (values ('{1}'::int[]), ('{}')) v(a)
--# rows
select array_agg(a) from (values ('{1}'::int[]), (null)) v(a)
--# rows
select array_agg(a) from (values ('{{{{{{1}}}}}}'::int[])) v(a)
--# rows
select g, string_agg(x, ','), string_agg(x, d order by k), string_agg(x, d order by k desc), string_agg(distinct x, ',' order by x), string_agg(x, null order by k), string_agg(x::bytea, '\x00' order by k), count(*) from (values (1, 1, 'a', '-'), (1, 2, null, '+'), (1, 3, 'b', '*'), (1, 4, 'a', null), (2, 5, null, '?'), (3, 6, '', '!'), (3, 7, 'é', '')) v(g, k, x, d) group by g order by g
--# rows
select string_agg(x, d order by k) from (select k, 'x' || k, case when k < 3000 then ',' else ';' end from generate_series(1, 4000) g(k) where k % 500 = 0) v(k, x, d)
--# rows
select length(string_agg(k::text, ',')), length(string_agg(k::text, ',' order by k desc)), array_length(array_agg(k), 1), (array_agg(k order by k desc))[1:3], (array_agg(k::text order by k))[1199:] from generate_series(1, 1200) g(k)
--# rows
select any_value(x), min(x), max(x), min(x::char(3)), max(x::bytea), min(a), max(a), min(array[x]), max(array[x, null]) from (values ('b', array[2, 1]), ('b', array[2, 1]), (null, null)) v(x, a)
--# rows
select min(x), max(x), min(y), max(y), min(x::bytea), max(x::bytea) from (values ('b', '{2,1}'::int[]), ('a', '{1,5}'), ('bb', '{2}'), ('', '{}'), (null, null), ('é', '{2,1,0}')) v(x, y)
--# rows
select regr_r2(y, x), regr_slope(y, x), regr_intercept(y, x), corr(y, x), covar_pop(y, x), covar_samp(y, x), regr_sxx(y, x), regr_syy(y, x), regr_sxy(y, x), regr_avgx(y, x), regr_avgy(y, x), regr_count(y, x) from (values (1::float8, 1::float8), (1, 2), (1, 3)) v(y, x)
--# rows
select regr_r2(y, x), regr_slope(y, x), regr_intercept(y, x), corr(y, x), covar_pop(y, x), covar_samp(y, x) from (values (1::float8, 1::float8), (2, 1), (3, 1)) v(y, x)
--# rows
select regr_r2(y, x), corr(y, x), covar_samp(y, x), regr_count(y, x), regr_sxx(y, x) from (values (1::float8, 1::float8), (null, 1), (3, null)) v(y, x)
--# rows
select regr_sxx(y, x), regr_syy(y, x), corr(y, x) from (values (1::float8, 'infinity'::float8), (2, 1)) v(y, x)
--# rows
select regr_sxx(y, x), regr_syy(y, x), regr_sxy(y, x) from (values ('infinity'::float8, 1::float8), (2, 1)) v(y, x)
--# rows
select stddev(x), variance(x), stddev_pop(x), var_pop(x), stddev(x::float8), var_pop(x::float4), stddev(x::int), var_samp(x::int8) from (values (1::numeric), (1), (1)) v(x)
--# rows
select stddev(x), variance(x), stddev_pop(x), var_pop(x) from (values (1::numeric), (1.0000000000000000001), (0.99999)) v(x)
--# rows
select stddev(x), variance(x), stddev_pop(x), var_pop(x) from (values ('nan'::numeric), (1)) v(x)
--# rows
select stddev(x), variance(x), stddev_pop(x), var_pop(x) from (values ('infinity'::numeric), (1), (2)) v(x)
--# rows
select stddev(x), variance(x), stddev_pop(x), var_pop(x) from (values (100000000::int8), (100000001), (9000000000)) v(x)
--# rows
select percentile_cont(p) within group (order by x), percentile_disc(p) within group (order by x) from (values (1::float8), (2), (4), (null), (8)) v(x), (values (0::float8), (0.25), (0.3), (0.5), (0.75), (1), (null)) q(p) group by p order by p
--# rows
select percentile_cont(array[0, 0.1, null, 0.999, 1]) within group (order by x), percentile_disc(array[[0, 0.1], [0.5, 1]]) within group (order by x), mode() within group (order by x), rank(3::float8) within group (order by x), dense_rank(4::float8) within group (order by x), percent_rank(9::float8) within group (order by x), cume_dist(4::float8) within group (order by x) from (values (1::float8), (2), (4), (4), (null), (8)) v(x)
--# rows
select mode() within group (order by x), mode() within group (order by x desc), mode() within group (order by x::text), mode() within group (order by x::char(2)) from (values (3), (1), (3), (1), (2), (null), (null), (null)) v(x)
--# rows
select mode() within group (order by i), percentile_disc(0.5) within group (order by i), percentile_cont(0.5) within group (order by i) from (values ('1 mon'::interval), ('30 days'), ('720:00'), ('1 day'), ('24:00')) v(i)
--# rows ordered
select * from generate_series(1, 5), generate_series(5, 1, -2) x(y) order by 1, 2
--# rows
select * from generate_series(2147483645, 2147483647)
--# rows
select * from generate_series(-2147483646, -2147483648, -1)
--# rows
select * from generate_series(9223372036854775806, 9223372036854775807)
--# rows
select * from generate_series(5, 1)
--# rows
select * from generate_series(1.5, 4.0, 0.75)
--# rows
select * from generate_series(4.0, 1.25, -0.5)
--# rows
select * from generate_series(1::numeric, 3)
--# rows
select * from generate_series(3::numeric, 1)
--# rows
select * from generate_series(1::numeric, 3, 0)
--# rows
select * from generate_series(1::numeric, 'nan', 1)
--# rows
select * from generate_series(1::numeric, 3, 'infinity')
--# rows
select * from generate_series(1::numeric, 3, null)
--# rows
select * from generate_series('2024-01-31'::timestamp, '2024-05-31', '1 mon')
--# rows
select * from generate_series('2024-03-31'::timestamp, '2023-11-30', '-1 mon')
--# rows
select * from generate_series('2024-03-09 12:00'::timestamptz, '2024-03-12 12:00', '1 day', 'America/New_York')
--# rows
select * from generate_series('2024-03-09 12:00'::timestamptz, '2024-03-10 12:00', '12:00')
--# rows
select * from generate_series('2024-03-12'::timestamptz, '2024-03-09', '-1 day -1:00', 'Europe/London')
--# rows
select * from generate_series('2024-01-01'::timestamp, '2024-01-02', '0')
--# rows
select * from generate_series('2024-01-01'::timestamp, '2024-01-02', '1 mon -30 days')
--# rows
select * from generate_series('2024-01-01'::timestamp, '2024-01-02', 'infinity')
--# rows
select * from generate_series('2024-01-01'::timestamptz, '2024-01-02', '-infinity')
--# rows
select count(*) from generate_series('294276-12-30'::timestamp, '294276-12-31', '1 day')
--# rows
select * from generate_series('2024-01-01'::date, '2024-01-03'::date, '1 day'::interval) d
--# rows
select * from unnest(array[1, 2], array['a', 'b', 'c'], '{}'::int[], null::text[]) with ordinality u(a, b, c, d, n)
--# rows
select * from unnest('[2:3][-1:0]={{1,2},{3,null}}'::int[]) with ordinality
--# rows
select g, u from (values (1, array[1, 2]), (2, '{}'), (3, null), (4, array[5])) v(g, a), lateral unnest(a) u
--# rows
select g, u from (values (1, array[1, 2]), (2, '{}'), (3, null), (4, array[5])) v(g, a) left join lateral unnest(a) u on true
--# rows
select unnest(array[1, 2, 3]), unnest(array['a', 'b']), generate_series(1, 0), 7
--# rows
select unnest('{1,2}'::oid[]), unnest('{a,null}'::varchar[]), unnest('{1.5,2}'::float4[]), unnest('{t,f,null}'::bool[])
--# rows
select generate_subscripts(a, 1), generate_subscripts(a, 2) from (values ('[3:5][2:3]={{1,2},{3,4},{5,6}}'::int[])) v(a)
--# rows
select generate_subscripts(a, 1, true) from (values ('[3:5]={1,2,3}'::int[])) v(a)
--# rows
select generate_subscripts('{1,2}'::int[], n), n from (values (0), (1), (2), (-1), (null)) v(n)
--# rows
select name, utc_offset, is_dst from pg_timezone_names() where name in ('UTC', 'Asia/Kolkata', 'Asia/Tokyo', 'Etc/GMT+5') order by name
--# rows
select abbrev, utc_offset, is_dst from pg_timezone_abbrevs() where abbrev in ('UTC', 'EST', 'EDT', 'IST', 'NZDT', 'Z') order by abbrev
--# rows
select count(*) > 150, count(distinct abbrev) = count(*) from pg_timezone_abbrevs()
--# rows
select count(*) > 400, count(distinct name) = count(*) from pg_timezone_names()
--# rows
select string_to_table(a, b), string_to_table(a, b, 'x') from (values ('a,x,,b', ','), ('axb', null), ('', ','), ('abc', '')) v(a, b)
--# rows
select x, x = any(array[1, 2, null]), x <> all(array[1, 2, null]), x = any(array[1, 2]), x <> all(array[1, 2]), x = any('{}'), x <> all('{}'::int[]), x > any(array[1, 2, null]), x < all(array[1, 2, null]), x >= all(array[0, 1]) from (values (0), (1), (3), (null)) v(x)
--# rows
select x::int2 = any(a::int2[]), x::int8 = any(a::int8[]), x::text = any(a::text[]), x::float8 = any(a::float8[]), x::numeric = any(a::numeric[]), x::oid = any(a::oid[]), x::text::char(3) = any(a::text[]::char(3)[]) from (values (0, '{0,1}'::int[]), (1, '{0,null}'), (3, '{3}'), (null, '{1}'), (4, null)) v(x, a)
--# rows
select k from generate_series(-3, 60) g(k) where k = any('{0,-3,5,7,9,11,13,15,17,19,21,23,25,27,29,31,33,35,37,1000000,-2147483648,2147483647}'::int[]) order by k
--# rows
select k from generate_series(-3, 60) g(k) where k <> all('{0,-3,5,7,9,11,13,15,17,19,21,23,25,27,29,31,33,35,37,1000000,-2147483648,2147483647,1,2,3,4,6,8,10,12,14,16}'::int[]) and k % 2 = 0 order by k
--# rows
select k from generate_series(1, 2000) g(k) where k % 97 = 0 and (k * 7)::int8 = any('{679,2716,4753,6790,8827,10864,12901,1,2,3,4,5,6,8,9,10,11}'::int8[]) order by k
--# rows
select k::text from generate_series(1, 40) g(k) where k::text = any(string_to_array('1,3,5,7,9,11,13,15,17,19,21,23,25,27,29,31,33,xyz,', ',')) order by 1
--# rows
select x in (1, 2, null), x not in (1, 2), x in (1, y), x in (x, 5), x not in (y, y + 1), x in (1.5, 2) from (values (1, 1), (2, 9), (null, 1), (5, 5)) v(x, y)
--# rows
select 1 in (x, y), 5 in (1, 2, 5), x in (1::int8, 2), 'a' in ('a', 'b'), x::text in ('1', '9') from (values (1, 1), (2, 9)) v(x, y)
--# rows
select 1 = any(array[[1, 2], [3, 4]]), 5 = any('[0:1]={5,6}'::int[]), 'a' like any(array['b', 'a%']), 'a' like all(array['a', 'a%', null]), 3 = any(null::int[]), 'ab' ~~* any('{A_}')
--# rows
select a[1], a[0], a[3], a[1:2], a[2:], a[:1], a[2:1], a[-5:9], a[:], a[null], a[1:null] from (values ('{1,2,3}'::int[]), ('[0:2]={7,8,9}'), ('{}'), (null), ('{null,5}')) v(a)
--# rows
select a[1][2], a[1], a[1:1], a[1:2][2:2], a[2:][:1], a[1:][1:1], a[3:3][1:2], a[1][2:2] from (values ('{{1,2},{3,4}}'::int[]), ('{{5,null},{6,7},{8,9}}')) v(a)
--# rows
select ('{a,b,"c d",null}'::text[])[2:3], ('{a,b,null}'::text[])[3], ('{1.5,2.25}'::numeric[])[2:2], ('{t,f}'::bool[])[1:1], ('{1,2,3}'::int8[])[2:3], ('{{1,2},{3,4}}'::int8[])[2:2][1:1]
--# rows
select array_fill(7, array[3]), array_fill(7, array[2, 2], array[0, -1]), array_fill(null::int, array[2]), array_fill('x'::text, array[2]), array_fill(1, '{}'), array_fill(1, array[2, 0])
--# rows
select array_fill(1, array[134217727, 3])
--# rows
select array_fill(1, array[2147483647, 2])
--# rows
select array_fill(1, array[2], array[2147483647])
--# rows
select array_fill(1, array[[1]])
--# rows
select array_fill(1, array[1, 2], array[1])
--# rows
select array_fill(1, array[-1])
--# rows
select a || b, a || 9, 9 || a, array_cat(b, a), array_append(b, null), array_prepend(null, b) from (values ('{1,2}'::int[], '{3}'::int[]), ('{}', '{4}'), ('{5}', '{}'), ('[5:6]={1,2}', '[0:0]={3}'), (null, '{1}'), ('{null}', null)) v(a, b)
--# rows
select '{{1,2}}'::int[] || '{3,4}'::int[], '{3,4}'::int[] || '{{1,2}}'::int[], '{{1,2}}'::int[] || '{{5,6},{7,8}}'::int[]
--# rows
select '{{1,2}}'::int[] || '{3}'::int[]
--# rows
select '{{{1}}}'::int[] || '{3}'::int[]
--# rows
select '[2147483647:2147483647]={1}'::int[] || 2
--# rows
select 2 || '[-2147483648:-2147483648]={1}'::int[]
--# rows
select array_append('{{1}}'::int[], 2)
--# rows
select array_remove(a, 2), array_replace(a, 2, 5), array_replace(a, null, 0), array_remove(a, null), array_position(a, 2), array_position(a, 2, 3), array_position(a, null), array_positions(a, 2), array_positions(a, null) from (values ('{1,2,3,2}'::int[]), ('[5:7]={2,null,2}'), ('{}'), (null)) v(a)
--# rows
select array_replace('{{1,2},{2,1}}'::int[], 2, null), array_remove('{a,b,a}'::text[], 'a'), array_position('{a,b}'::text[], 'b'), array_position('{1.0,2.50}'::numeric[], 2.5), array_position('{nan,1}'::float8[], 'nan'), array_position('{t,f}'::bool[], false), array_position('{1,2}'::int8[], 2::int8), array_position('{1,2}'::int2[], 2::int2)
--# rows
select array_remove('{{1}}'::int[], 1)
--# rows
select array_position('{{1}}'::int[], 1)
--# rows
select array_position('{1}'::int[], 1, null)
--# rows
select a @> b, a <@ b, a && b, a = b, a < b, a > b, a <= b from (values ('{1,2,3}'::int[], '{2,1,1}'::int[]), ('{}', '{}'), ('{1}', '{}'), ('{1,null}', '{null}'), ('{{1,2}}', '{1,2}'), ('{1,2}', '[0:1]={1,2}'), ('{1,2}', '{1,2,3}'), ('{nan}'::float4[]::int[], '{1}')) v(a, b) where a is not null
--# rows
select '{1.5,nan}'::float4[] @> '{nan}', '{1.5,nan}'::float8[] @> '{nan}', '{-0}'::float8[] @> '{0}', '{-0}'::float4[] && '{0}', '{1.50}'::numeric[] <@ '{1.5}', '{a,b}'::text[] && '{b,c}', '{abc }'::char(5)[] @> '{abc}'
--# rows
select array_to_string(a, ','), array_to_string(a, ',', '*'), array_to_string(a, null), array_to_string(a, ',', null), array_dims(a), array_ndims(a), array_length(a, 1), array_length(a, 2), array_lower(a, 1), array_upper(a, 1), cardinality(a), a::text from (values ('{1,null,3}'::int[]), ('{}'), ('[-1:0][2:3]={{1,2},{3,null}}'), (null)) v(a)
--# rows
select array_to_string('{\\x01,\\xff}'::bytea[], ' '), array_to_string('{"a b",null,""}'::text[], '-', '?'), array_to_string('{ab ,c}'::char(3)[], '|'), array_to_string('{1.50,2}'::numeric[], ' ')
--# rows
select string_to_array(a, b), string_to_array(a, b, 'x'), string_to_array(a, b, '') from (values ('a,x,,b', ','), ('axb', null), ('', ','), ('abc', ''), ('a--b---c', '--'), (null, ','), ('éxé', 'x')) v(a, b)
--# rows
select trim_array(a, n) from (values ('{1,2,3}'::int[], 1), ('{1,2,3}', 0), ('{1,2,3}', 3), ('[5:7]={1,2,3}', 2), ('{{1,2},{3,4}}', 1)) v(a, n)
--# rows
select trim_array('{1,2,3}'::int[], 4)
--# rows
select trim_array('{1,2,3}'::int[], -1)
--# rows
select array_sample('{1,2,3}'::int[], 4)
--# rows
select width_bucket(x, array[1, 3, 5]::float8[]), width_bucket(x::int, array[1, 3, 5]), width_bucket(x::numeric, '{}'::numeric[]), width_bucket(x::int8, array[2]::int8[]), width_bucket(x::text, array['1', '3']) from (values (0::float8), (1), (2), (3), (5), (6)) v(x)
--# rows
select width_bucket(1, array[1, null])
--# rows
select width_bucket(1, array[[1]])
--# rows
select array[x, x + 1], array[[x], [x]], array[array[x, 1], array[2, x]], array[x::text, null], array[]::int[], array['{}'::int[], '{}'::int[]] from (values (1), (null)) v(x)
--# rows
select array[a, b] from (values ('{1}'::int[], '{2}'::int[]), ('[2:2]={1}', '[2:2]={2}'), (null, null)) v(a, b)
--# rows
select array[a, b] from (values ('{1}'::int[], '{2,3}'::int[])) v(a, b)
--# rows
select '{1,2'::int[]
--# rows
select '{1,,2}'::int[]
--# rows
select '{1}}'::int[]
--# rows
select '[1:2]={1}'::int[]
--# rows
select '[2:1]={}'::int[]
--# rows
select '{{1,2},{3}}'::int[]
--# rows
select '{{1},2}'::int[]
--# rows
select '{"a}'::text[]
--# rows
select '{a"b"}'::text[]
--# rows
select '{ a b , "c" , null, "null", NULL, \{ }'::text[], '  { { 1 } , { 2 } }  '::int[], '[ 1 : 1 ]={5}'::int[], '[-3]={1}'::int[], '[2]={1,2}'::int[]
--# rows
select '{{{{{{{1}}}}}}}'::int[]
--# rows
select '{1.5,2.5}'::numeric[]::int[], '{1,2}'::int[]::text[], '{1,x}'::text[]::int[]
--# rows
select '{1.5,2.5}'::numeric[]::int[], '{1,2}'::int[]::text[], '{abcdef,g}'::varchar(3)[], '{abc}'::char(5)[]::text[], '{abcdef}'::text[]::varchar(2)[], '{1.255}'::numeric(5,2)[], '{t}'::bool[]::text[], '{2024-01-01}'::date[]::timestamp[]
--# rows
select '{1,2147483648}'::int8[]::int[]
--# rows
select '{abcdef}'::varchar(3)[] = '{abc}'
--# rows
select regr_syy(y, x) from (values (1.7e308::float8, 1::float8), ('-1.7e308'::float8, 1::float8)) v(y, x)
--# rows
select regr_sxx(y, x) from (values (1::float8, 1.7e308::float8), (1::float8, '-1.7e308'::float8)) v(y, x)
--# rows
select regr_sxy(y, x) from (values (1e200::float8, 1e200::float8), ('-1e200'::float8, '-1e200'::float8)) v(y, x)
--# rows
select 1.7e308::float8, -1e200::float8, 1e-300::float8, 3e38::float4, -0.0::float8, 1_000.5::float8, 0x1ffffffffffffffff::float8, 1.5::float4, x < 1e300, x * 1e100 from (values (2::float8), (1e301)) v(x)
--# rows
select 1e-400::float8
--# rows
select to_timestamp((-1 - n)::float8) from (values (210866803200)) v(n)
--# rows
select 1e-60::float4
--# rows
select 123456789012345678901234567890123456789012.5::float8, 0.1234567890123456789012345678901234567890123::float4
--# rows
select '1e-400'::jsonb::float8
--# rows
select '1e-308'::jsonb::float8, '0e-400'::jsonb::float8, ('1e-30'::jsonb)::float8
--# rows
select n, md5(repeat('a', n)), md5(repeat('a', n)::bytea) from generate_series(50, 70) g(n)
--# rows
select chr(1114111) = U&'\+10FFFF', ascii(chr(1114111)), unistr('\+10FFFF') = chr(1114111), unistr('\U0010FFFF') = chr(1114111), chr(1), ascii(chr(55295)), ascii(chr(57344))
--# rows
select percentile_cont(1.23456789012345678::float8) within group (order by x) from (values (1::float8)) v(x)
--# rows
select percentile_disc(array[0.5, -1234567.891]::float8[]) within group (order by x) from (values (1::float8)) v(x)
--# rows
select 'J2451187'::date, 'J2451187'::timestamp, 'J2451187.5'::timestamp, 'J2451187.25 '::timestamptz, 'julian2451187'::date
--# rows
select 'J-1'::date
--# rows
select 'J2451187.2a'::timestamp
--# rows
select 'J2451187.123456789'::timestamp, 'J0'::date, 'J0.999999'::timestamp
--# rows
select extract(doy from d), extract(doy from d::timestamp), extract(doy from d::timestamptz) from (values ('2000-12-31'::date), ('1900-12-31'), ('2004-03-01'), ('2100-03-01'), ('2400-03-01'), ('0001-12-31 BC'), ('2001-12-31')) v(d)
--# rows
select date_trunc(repeat('é', 40), timestamp '2024-01-01')
--# rows
select date_trunc('x' || repeat('é', 40), timestamp '2024-01-01')
--# rows
select extract(epoch from date_trunc(repeat('a', 62) || 'é', timestamp '2024-01-01'))
--# rows
select '0x1.00000000000008001p0'::float8, '0x1.0000000000000800p0'::float8, '0x1.0000000000001800p0'::float8, '0x100000000000008001'::float8, '0x100000000000008000'::float8, '0x0.0000000000001p-1022'::float8, '0x0.00000000000018p-1022'::float8, '0x0.000000000000080001p-1022'::float8
--# rows
select '0x1.0000010001p0'::float4, '0x1.000001p0'::float4, '0x1.000003p0'::float4, '0x0.000002p-126'::float4, '0x0.000003p-126'::float4
--# rows
select '0x0.000001p-126'::float4
--# rows
select timestamp '2024-07-01' at time zone 'EST5EDT,M3.2.0,M11.1.0', timestamp '2024-01-01' at time zone 'EST5EDT,M3.2.0,M11.1.0'
--# rows
select timestamp '2024-07-01' at time zone 'EST5EDT;M3.2.0,M11.1.0'
--# rows
select to_char(x, '9EEEE'), to_char(x, '9.EEEE'), to_char(x, '9.9EEEE'), to_char(x::float8, '9EEEE'), to_char(x::float8, '9.999EEEE'), to_char(x::float4, '9EEEE') from (values (0::numeric), (1), (9.99), (12345.678), (-0.00012), (0.5), (15), (25)) v(x)
--# rows
select to_char(d, 'RM rm FMRM MM FMMM J FMJ DDD FMDDD W WW IW Q CC') from (values ('0001-01-05 BC'::timestamp), ('0001-12-05 BC'), ('2024-12-30'), ('2000-02-29'), ('4714-11-24 BC')) v(d)
--# rows
select to_char(i, 'RM rm MM HH24 HH12 YYYY') from (values ('1 mon'::interval), ('-1 mon'), ('13 mons'), ('0'), ('-12 mons'), ('-13 mons -25:00')) v(i)
--# rows
select to_char(i, 'HH24:MI:SS.US HH12 AM SSSS MS') from (values ('-01:02:03.456'::interval), ('25:02:03.4'), ('-00:00:00.000001'), ('12:00'), ('-12:30')) v(i)
--# rows
select to_timestamp('44BC', 'YYYYBC'), to_date('1 4 1902', 'Q MM YYYY'), to_date('3 4 21 01', 'W MM CC YY'), to_date('2458872', 'J'), to_date('44-02-01 BC','YYYY-MM-DD BC'), to_date('-44-02-01','YYYY-MM-DD'), to_date('-44-02-01 BC','YYYY-MM-DD BC'), to_date('2001 100', 'YYYY DDD')
--# rows
select to_date('21', 'CC'), to_date('-5', 'CC'), to_date('-5 01', 'CC YY'), to_date('20 0', 'CC YY'), to_date('5 BC', 'CC BC'), to_date('00', 'YY'), to_date('99', 'YY'), to_date('70', 'YY'), to_date('69', 'YY'), to_date('995', 'YYY'), to_date('1,995', 'Y,YYY'), to_date('5', 'Y')
--# rows
select to_number('12,454.8-', '99G999D9S'), to_number('-12,454.8', 'S99G999D9'), to_number('<564646.654564>', '999999.999999PR'), to_number('0.00001-', '9.999999S'), to_number('1st', '9th'), to_number('34th.5', '99th.9'), to_number('+ 1', '9 9'), to_number('$1,2 3', 'L9,9 9')
--# rows
select to_char(x, '99PR'), to_char(x, '09PR'), to_char(x, 'FM99.99PR'), to_char(x, '9S'), to_char(x, '9 9S'), to_char(x, 'S99'), to_char(x, 'MI99'), to_char(x, '99MI'), to_char(x, 'SG99'), to_char(x, '99SG'), to_char(x, 'PL99'), to_char(x, '0009'), to_char(x, '9990.9'), to_char(x, 'FM9990.90') from (values (-5), (0), (5), (42), (-123)) v(x)
--# rows
select x, justify_interval(x), justify_days(x), justify_hours(x) from (values ('2147483647 days 23:00'::interval), ('-2147483640 days -23:00'), ('35 days -1 hour'), ('-35 days 1 hour'), ('0 days 720:00'), ('1 mon -30 days -24:00'), ('1 mon -1 hour'), ('-1 mon 1 hour'), ('-1 mon 30 days'), ('-1 mon 31 days'), ('2147483647 mons -1 day')) v(x)
--# rows
select justify_interval('2147483647 mons 30 days'::interval)
--# rows
select justify_interval('2147483647 days 24:00'::interval), justify_interval('-2147483648 days -24:00'::interval)
--# rows
select width_bucket(x::float8, '-1.7e308'::float8, '1.7e308'::float8, 4), width_bucket(x::float8, '1.7e308'::float8, '-1.7e308'::float8, 7) from (values ('0'), ('-1.7e308'), ('1.7e308'), ('1e308'), ('-9e307'), ('5'), ('-1.2e308'), ('1.6e308')) v(x)
--# rows
select to_number('.-01', '9.99S')
--# rows
select to_number(' - 1', 'S 9')
--# rows
select 'J2451187.5'::time, 'J2451187 04:05'::time, 'T040506.789+08'::time, 'J2451187.25 +08'::timetz, 'J2451187 T040506.789-08'::timetz, 'T0405'::time, 'J0.999999'::time
--# rows
select 'J2451187.2x'::time
--# rows
select 'J2451187.2.3'::time
--# rows
select 'J-5'::time
--# rows
select 'J2451187.123456 am'::time, '12:30 am'::time, '12:30 pm'::time, '1:30 pm'::time
--# rows
select '040506.789-08'::timetz, '040506-08'::timetz, '2001-12-27 040506-08'::timetz, '04:05:06 PST'::timetz, '2001-07-27 04:05:06 America/New_York'::timetz, '04:05 zulu'::timetz, 'allballs'::timetz, '0405'::timetz, '040506'::time
--# rows
select '04.05'::time
--# rows
select '1.5 04:05'::time
--# rows
select '99.5.06'::time
--# rows
select '04:05:06 BC'::time
--# rows
select '2001-07-27 BC 04:05:06 America/New_York'::timetz, '2001-07-27 AD 04:05:06 America/New_York'::timetz
--# rows
select 'T T 04:05'::time
--# rows
select 'J J2451187'::time
--# rows
select '04:05 dst'::timetz
--# rows
select '2001-07-27 04:05 est dst'::timetz, '2001-07-27 04:05 est'::timetz, '2001-07-27 04:05 edt'::timetz
--# rows
select t = z, t < z, t > z, z > t from (values ('294276-12-31 23:59:59.999999'::timestamp, 'infinity'::timestamptz), ('4714-11-24 00:00:00 BC', '-infinity'), ('294276-12-31 23:59:59', '294276-12-31 23:59:59+00'), ('4714-11-24 00:00:00 BC', '4714-11-24 00:00:00+00 BC')) v(t, z)
--# rows
select t at time zone 'MSK', t at time zone 'MSD', t at time zone 'EST', t at time zone 'EDT', t at time zone 'IRT', t at time zone 'VET', t at time zone 'NOVT' from (values ('1850-01-01 00:00+00'::timestamptz), ('1935-06-01 12:00+00'), ('1991-07-01 00:00+00'), ('2010-12-01 00:00+00'), ('2012-07-01 00:00+00'), ('2024-07-01 00:00+00')) v(t)
--# rows
select t at time zone 'MSK', t at time zone 'MSD', t at time zone 'EST', t at time zone 'EDT', t at time zone 'IRT', t at time zone 'VET', t at time zone 'NOVT' from (values ('1850-01-01 00:00'::timestamp), ('1935-06-01 12:00'), ('1991-07-01 00:00'), ('2010-12-01 00:00'), ('2011-03-27 02:30'), ('2014-10-26 01:30'), ('2024-07-01 00:00')) v(t)
--# rows
select '1.5. day'::interval
--# rows
select '1. 2:03'::interval
--# rows
select '1. day'::interval, '.5 day'::interval, '-0.5 mon'::interval, '1.25 years'::interval, '-1.75 weeks'::interval, '1 day ago'::interval, '-1 day 2:03 ago'::interval
--# rows
select to_date('2024-02-30', 'YYYY-MM-DD')
--# rows
select to_date('2024 366', 'YYYY DDD'), to_date('2024-W01-1', 'IYYY-"W"IW-ID'), to_date('2024 371', 'IYYY IDDD'), to_date('2024 5 2', 'YYYY WW D'), to_date('2024 3 2', 'YYYY MM W'), to_date('2024 Q3', 'YYYY "Q"Q'), to_date('2024 IV 05', 'YYYY RM DD'), to_date('2024 7', 'YYYY D')
--# rows
select to_date('2023 366', 'YYYY DDD')
--# rows
select to_date('2024 372', 'IYYY IDDD')
--# rows
select to_date('20,24-1- 5', 'YY,YY-MM-DD')
--# rows
select to_date('2,024 12', 'Y,YYY MM'), to_date('2, 024 12', 'Y,YYY MM')
--# rows
select to_timestamp('2024-01-01 1', 'YYYY-MM-DD MS'), to_timestamp('2024-01-01 12', 'YYYY-MM-DD MS'), to_timestamp('2024-01-01 1', 'YYYY-MM-DD US'), to_timestamp('2024-01-01 123456', 'YYYY-MM-DD US'), to_timestamp('2024-01-01 .5', 'YYYY-MM-DD .FF1'), to_timestamp('2024-01-01 12 am', 'YYYY-MM-DD HH am'), to_timestamp('86399', 'SSSS'), to_timestamp('2024 0', 'YYYY SSSSS')
--# rows
select to_timestamp('86400', 'SSSS')
--# rows
select to_timestamp('2024-01-01 13 pm', 'YYYY-MM-DD HH pm')
--# rows
select ceil(x), floor(x), trunc(x), round(x), trunc(x, 2), round(x, 30), x::int from (values (0.0), (1e-38), (-1e-38), (0.5)) v(x)
--# rows
select ceil(x), floor(x), trunc(x), trunc(x, 2) from (select a * b from (values (1e-30::numeric, 1e-30::numeric), (-1e-30, 1e-30), (0, 1e-30)) v(a, b)) v(x)
--# rows
select round(x) from (select a * b from (values (1e-30::numeric, 1e-30::numeric), (-1e-30, 1e-30), (0, 1e-30)) v(a, b)) v(x)
--# rows
select trunc('nan'::numeric, 2), trunc('infinity'::numeric, -2), round('-infinity'::numeric, 40), trunc('nan'::numeric, -5)
--# rows
select 'infinity'::interval + 'infinity'::interval, '-infinity'::interval + '-infinity'::interval, 'infinity'::interval - '-infinity'::interval
--# rows
select 'infinity'::interval - 'infinity'::interval
--# rows
select x::float8::int2 from (values (32767.4), (-32768.4)) v(x)
--# rows
select 32767.5::float8::int2
--# rows
select 2147483647.5::float8::int4
--# rows
select generate_series('2024-01-01'::timestamptz, '2024-01-01 02:00', '1 hour', 'EST'), generate_series('2024-01-01'::timestamptz, '2024-01-03', '1 day', '<+05>-5')
--# rows
select g from generate_series('2024-03-09 12:00'::timestamptz, '2024-03-12', '1 day', 'America/New_York') g
--# rows
select g from generate_series('2024-03-09 12:00'::timestamptz, '2024-03-12', '1 day 2 hours', 'EST') g
--# rows
select g from generate_series('2024-01-31'::timestamp, '2024-06-01', '1 mon') g
--# rows
select g from generate_series('2024-01-31'::timestamp, '2023-06-01', '-1 mon') g
--# rows
select count(*) from generate_series('2024-01-01'::timestamp, '2024-06-01', '1 hour')
--# rows
select count(*), min(g), max(g) from generate_series('2024-06-01'::timestamp, '2023-01-01', '-1 hour') g
--# rows
select g from generate_series('2024-01-01'::timestamp, 'infinity', '1000 years') g
--# rows
select count(*), sum(g) from generate_series(1::numeric, 5000, 1) g
--# rows
select count(*), sum(g), min(g) from generate_series(5000::numeric, 1, -1.5) g
--# rows
select string_agg(i::text, ',') from generate_series(1, 300) g(i)
--# rows
select string_agg(repeat('x', i), '--' order by i desc) from generate_series(1, 60) g(i)
--# rows
select array_agg(i::int2), array_agg(i::float4), array_agg(i::float8), array_agg(i::oid), array_agg(i) from generate_series(1, 5) g(i)
--# rows
select g from generate_series('2024-01-31 20:00+00'::timestamptz, '2024-06-30 20:00+00', '1 mon', 'EST') g
--# rows
select g from generate_series('2024-01-31 20:00+00'::timestamptz, '2024-06-30 20:00+00', '1 mon', '<+07>-7') g
--# rows
select '2024-07-01 12:00+00'::timestamptz at time zone 'EST5EDT;M3.2.0,M11.1.0', '2024-01-01 12:00+00'::timestamptz at time zone 'EST5EDT;M3.2.0,M11.1.0'
--# rows
select '2024-07-01 12:00+00'::timestamptz at time zone 'EST5EDTM3.2.0,M11.1.0'
--# rows
select '2024-07-01 12:00+00'::timestamptz at time zone 'EST5EDT4M3.2.0,M11.1.0'
--# rows
select to_date('2, 024', 'Y,YYY'), to_date('2,  024', 'Y,YYY'), to_date('12,024 05', 'Y,YYY MM')
--# rows
select to_date(' /2024', '/YYYY'), to_date('  2024', ' YYYY'), to_date('2024  /05', 'YYYY/MM'), to_date('   2024-  05', '-YYYY-MM')
--# rows
select to_number('12.34-', '99.99S'), to_number('1.5-', '9.9S'), to_number('1.5-', 'S9.9'), to_number('12.3-', 'S99.99'), to_number('1-', 'S9')
--# rows
select to_number('1th 3', '9TH 9'), to_number('1.5th3', '9.9TH9'), to_number('1.5 3', '9.9TH9')
--# rows
select var_pop(x), var_samp(x), stddev_pop(x), stddev_samp(x), avg(x) from (values (123456789012345678::numeric), (923456789012345678), (-523456789012345678), (7)) v(x)
--# rows
select var_pop(x), stddev_samp(x) from (values (1234567890123456789::int8), (-9123456789012345678), (77)) v(x)
--# rows
select var_pop(x), stddev_samp(x) from (values (12345678901234567.1::numeric), (-91234567890123456.7), (77.5)) v(x)
--# rows
select var_samp(x), stddev_pop(x) from (values (1234567890.123456789::numeric), (-9123456789.0123456), (77.5)) v(x)
--# rows
select count(*) from (select distinct a from (values (array[1.0, null]), (array[1.00, null]), (array[1.0, 2]), (array[null, 1.0])) v(a)) w
--# rows
select a, count(*) from (values (array[0::float8, 1]), (array['-0'::float8, 1]), (array['nan'::float8]), (array['nan'::float8])) v(a) group by a order by a
--# rows
select v.a, w.b from (values (array[1.0, 2.50])) v(a) join (values (array[1.00, 2.5]), (array[1, 2])) w(b) on v.a = w.b
--# rows
select covar_pop(y, x), regr_sxy(y, x), regr_sxx(y, x), corr(y, x) from (values (1::float8, 'infinity'::float8), (2, 1), (3, 5)) v(y, x)
--# rows
select covar_pop(y, x), regr_sxy(y, x), regr_syy(y, x), corr(y, x) from (values (2::float8, 1::float8), ('-infinity', 7), (3, 5)) v(y, x)
--# rows
select exp(0.69314718055994530941::numeric), exp(1.38629436111989061883::numeric), exp(2.07944154167983592825::numeric), exp(6.93147180559945309417::numeric), exp(-0.69314718055994530942::numeric)
--# rows
select percentile_cont(1.23456789012) within group (order by x) from (values (1::float8)) v(x)
--# rows
select percentile_cont(array[0.25, 0.5, 0.9]) within group (order by x), percentile_disc(0.5) within group (order by x) from (values ('1 day'::interval), ('2 days 03:00'), ('1 mon'), ('-5 days')) v(x)
--# rows
select to_char(1.5::float4, '99V99'), to_char(12::float4, 'RN'), to_char(12.5::float4, '99.9'), to_char(0.05::float4, '9V999')
--# rows
select x, exp(x) from (values (0.142299159703896252::numeric), (0.835446340263841562::numeric), (2.221740701383732180::numeric), (0.38915923763542205059::numeric), (1.08230641819536736001::numeric), (2.46860077931525797884::numeric), (0.189732212938528336946774::numeric), (0.882879393498473646364006::numeric), (2.269173754618364265198471::numeric), (0.237165266173160421183468505286::numeric), (0.930312446733105730600700626744::numeric), (2.316606807852996349435164869661::numeric)) v(x)
--# rows
select var_samp(x), var_pop(x) from (values (123456.1234567890123::numeric), (912345.6789012345678), (5.5)) v(x)
--# rows
select var_samp(x), stddev_pop(x) from (values (123456789.1234567891::numeric), (912345678.9012345678), (5.5)) v(x)
--# rows
select 0.1::real::float8, 0.1::float8::real, 16777217.0::real::float8, 0.1::real::float8::real, 1.25::numeric(3,1)::float8, 1.25::numeric(3,1)::real, 1e39::float8::real::text
--# rows
select 0.1::real::float8, 0.1::float8::real, 16777217.0::real::float8, 0.1::real::float8::real, 1.25::numeric(3,1)::float8, 1.25::numeric(3,1)::real
--# rows
select covar_pop(y, x), regr_sxy(y, x), regr_sxx(y, x), regr_syy(y, x) from (values (1::float8, 2::float8), (3, 'infinity'), (5, 4)) v(y, x)
--# rows
select covar_pop(y, x), regr_sxy(y, x), regr_sxx(y, x), regr_syy(y, x) from (values (2::float8, 1::float8), ('-infinity', 3), (4, 5)) v(y, x)
--# rows
select covar_pop(y, x) from (values (1e200::float8, 1e200::float8), (-1e200, 3e200)) v(y, x)
--# rows
select x::float8 from (values ('0x1p-1074'), ('0x1.8p-1074'), ('0x1.8p-1073'), ('0x1.000001p-1060'), ('0x1.fffffffffffffp-1023'), ('0x1.fffffffffffff8p-1'), ('0x1.fffffffffffff7p-1'), ('0x.8p-1073')) v(x)
--# rows
select x::float4 from (values ('0x1p-149'), ('0x1.8p-149'), ('0x1.8p-148'), ('0x1.000001p-140'), ('0x1.fffffep-127'), ('0x1.ffffffp-1'), ('0x1.fffffe8p-1')) v(x)
--# rows
select '0x1p-1075'::float8
--# rows
select a[2:3][1:2][2:2], a[1:1][2:2][1:2], a[2][:1][:1], a[:][2:][2:] from (values (array[[[1, 2], [3, 4]], [[5, 6], [7, 8]], [[9, 10], [11, 12]]])) v(a)
--# rows
select a[2:2][1:3][2:2][1:2], a[1:2][2:3][1:1][2:2] from (select array_agg(b) from (select array_agg(c) from (select g / 6 k, g / 2 j, array[array[g, 0], array[g, 1]] c from generate_series(0, 11) g) x group by k order by k) y(b)) z(a)
--# rows
select justify_interval('-1 mon'::interval), justify_interval('1 mon'::interval), justify_interval('-1 mon 30 days'::interval), justify_interval('1 mon -1 day'::interval)
--# rows
select date_trunc('hour', timestamptz '2024-11-03 05:30+00', 'America/New_York'), date_trunc('minute', timestamptz '2024-11-03 05:30:20+00', 'America/New_York'), date_trunc('day', timestamptz '2024-11-03 06:30+00', 'America/New_York')
--# rows
select '+-5'::float8
--# rows
select '--5'::float8
--# rows
select '-+5'::float4
--# rows
select asinh(1.7e308::float8), acosh(1.7e308::float8), asinh(-1.7e308::float8), atanh(1e-300::float8)
--# rows
select erf(2e-323::float8), erf(-2e-323::float8), erf(5e-324::float8), erfc(5e-324::float8), erf(1e-17::float8), erf(1.4e-17::float8), erf(1.3877787807814457e-17::float8)
--# rows
select ceil(1e-40::numeric), floor(-1e-40::numeric), ceil(-1e-40::numeric), floor(1e-40::numeric), ceil(0::numeric), floor(0.00::numeric)
--# rows
select round('NaN'::numeric, 65530), trunc('NaN'::numeric, 65530), round('Infinity'::numeric, 65530), trunc('-Infinity'::numeric, -65530)
--# rows
select timezone('FOO0BAR,J1/0,J1/1', timestamptz '2024-06-01 12:00+00'), timezone('FOO0BAR,J1/0,J1/1', timestamp '2024-01-01 12:00'), timezone('FOO0BAR,J1/0,J1/1', timestamptz '2024-01-01 00:30+00')
--# rows
select timezone('MSK', timestamp '2014-10-25 20:00'), timezone('MSK', timestamp '2014-10-25 23:30'), timezone('MSK', timestamp '2014-10-26 05:00'), timezone('MSK', timestamp '2011-03-27 01:00'), timezone('MSK', timestamp '2011-03-26 20:00')
--# rows
select date_part(repeat('é', 40), timestamp '2024-01-01')
--# rows
select date_part('a' || repeat('é', 40), timestamp '2024-01-01')
--# rows
select array_agg(gcd(x, y) order by lcm(x, y)) from (values (2.0, 3.0), (4.0, 4.0)) v(x, y)
--# rows
select 1_000_000_000_000_000_000_000_000_000_000_000_000_000_000::float8, 1_000.5::float4
--# rows
select 1e-400::float8
--# rows
select array['{}'::int[], array[1]]
--# rows
select array['{}'::int[], '{}'::int[]], array_cat('{}'::int[], array[1]), array_cat(array[1], '{}'), array_cat('{}'::int[], '{}'), array_cat('[2:3]={1,2}'::int[], '[5:5]={3}')
--# rows
select g, erf(x)::numeric, erfc(x)::numeric, erf(-x)::numeric, erfc(-x)::numeric from (values (1, 1.25::float8), (2, 0.84375), (3, 2.857142857142857), (4, 0.25), (5, 28), (6, 6), (7, 0.24999999999999997), (8, 0.8437499999999999), (9, 27.999999999999996), (10, 5.999999999999999), (11, 0), (12, 1e-300)) v(g, x) order by g
--# rows
select x, asinh(x)::numeric, acosh(x)::numeric, atanh(1 / x)::numeric from (values (2::float8), (268435456), (268435455.99999997), (268435456.00000006), (2.0000000000000004), (1.9999999999999998), (4), (3.9999999999999996)) v(x) order by x
--# rows
select asinh(3.725290298461914e-09::float8), asinh(3.7252902984619136e-09::float8), atanh(3.725290298461914e-09::float8), atanh(0.5::float8), atanh(-0.5::float8), atanh(0.49999999999999994::float8), asinh('-0'::float8), atanh('-0'::float8)
--# rows
select array[timestamp '2020-01-01 00:00:00.6', timestamp '2020-01-01 00:00:00.45']::timestamp(0)[], array[time '10:00:00.67']::time(1)[], array[interval '1.67 s']::interval(0)[], array[1.67, 2.5]::numeric(3)[]
--# rows
select interval 'infinity' * 0
--# rows
select interval '-infinity' * -0.0::float8
--# rows
select interval 'infinity' / 0
--# rows
select interval 'infinity' * -1, interval '-infinity' * -2.5, interval 'infinity' / -3, interval '-infinity' / 3, interval '1 mon' * 0, interval '1 mon -3 days' / -7
--# rows
select justify_interval(x), justify_days(x), justify_hours(x), x from (values ('0 mon 40 days -25:00'::interval), ('-1 mon 1 day'), ('1 mon -30 days'), ('-1 mon 0 days 24:00'), ('1 day -24:00'), ('-1 day 24:00'), ('1 day -00:00:01'), ('30 days -1 mon'), ('-1 mon 0 day 00:00:01'), ('1 mon 0 day -00:00:01'), ('-30 days'), ('-24:00')) v(x)
--# rows
select interval '1.', interval '.5', interval '1. day', interval '.5 day', interval '-.5', interval '1.5.5'
--# rows
select interval '1.5', interval '-0.5 mon', interval '0.1 year', interval '1.23456789 s', interval '-1.9999999 s'
--# rows
select to_date('0000-01-01', 'YYYY-MM-DD')
--# rows
select to_date('0', 'Y'), to_date('00', 'YY'), to_date('000', 'YYY'), to_date('1', 'Y'), to_date('99', 'YY'), to_date('70', 'YY'), to_date('69', 'YY')
--# rows
select to_date('20 00', 'CC YY'), to_date('20 01', 'CC YY'), to_date('-1 00', 'CC YY'), to_date('-1 05', 'CC YY'), to_date('21', 'CC'), to_date('-2', 'CC'), to_date('00 05', 'CC YY')
--# rows
select to_date('-1', 'YYYY'), to_date('0001 BC', 'YYYY BC'), to_date('-1 BC', 'YYYY BC'), to_date('44-02-01 BC', 'YYYY-MM-DD BC')
--# rows
select to_char(x, 'RM|rm|MM|FMMM|YYYY|FMYYYY|CC|Q|IYYY|DD|DDD|HH|HH12|HH24|AM|SSSS') from (values (interval '0'), ('1 mon'), ('-1 mon'), ('12 mons'), ('-12 mons'), ('13 mons'), ('-13 mons'), ('1 year -1 mon'), ('-25:00'), ('12:00'), ('-12:00')) v(x)
--# rows
select to_date('1,000', 'Y,YYY'), to_date('0,001', 'Y,YYY')
--# rows
select to_date(',100', 'Y,YYY')
--# rows
select to_date('1000', 'Y,YYY')
--# rows
select to_date('99999999999', 'YYYY')
--# rows
select to_date('2147483648', 'YYYY')
--# rows
select to_timestamp('2147483648', 'SSSS')
--# rows
select to_timestamp('4294967297', 'MS'), to_timestamp('5', 'US'), to_timestamp('.5', '.US'), to_timestamp('123456789', 'US')
--# rows
select to_date('20240229', 'YYYYMMDD'), to_date('120240229', 'YYYYMMDD'), to_date('2024229', 'YYYYMMDD'), to_date('202402', 'YYYYMMDD'), to_date('2024 7', 'IYYY IW'), to_date('2024-01-8', 'IYYY-IW-ID')
--# rows
select date_trunc(u, timestamptz '2024-11-03 05:47:33.123456+00', 'America/New_York') from unnest(array['microsecond', 'millisecond', 'second', 'minute', 'hour', 'day', 'week', 'month', 'quarter', 'year', 'decade', 'century', 'millennium']) u
--# rows
select u, date_trunc(u, timestamptz '2024-11-03 06:47:33.123456+00', 'Australia/Lord_Howe') from unnest(array['microsecond', 'millisecond', 'second', 'minute', 'hour', 'day', 'month', 'quarter', 'year', 'decade', 'century', 'millennium']) u
--# rows
select u, date_trunc(u, timestamp '0044-03-15 12:34:56 BC') from unnest(array['microsecond', 'millisecond', 'second', 'minute', 'hour', 'day', 'month', 'quarter', 'year', 'decade', 'century', 'millennium']) u
--# rows
select u, date_trunc(u, interval '-1234 years 5 mons -40 days -12:34:56.789') from unnest(array['microsecond', 'millisecond', 'second', 'minute', 'hour', 'day', 'month', 'quarter', 'year', 'decade', 'century', 'millennium']) u
--# rows
select g, pg_size_pretty(x), pg_size_pretty(-x), pg_size_pretty(x - 1), pg_size_pretty(1 - x) from (select g, 10240::bigint << g x from generate_series(0, 48) g) v order by g
--# rows
select g, pg_size_pretty(x), pg_size_pretty(x - 1), pg_size_pretty(-x) from (select g, (20479::bigint << (10 * g)) / 2 + 1 x from generate_series(0, 4) g) v order by g
--# rows
select ln(0::numeric)
--# rows
select ln(-1::numeric)
--# rows
select log(2, 0::numeric)
--# rows
select log(1::numeric, 5)
--# rows
select array_agg(distinct x order by x), array_agg(distinct x), count(distinct x), string_agg(distinct x::text, ',') from (values (0::float8), ('-0'), ('NaN'), ('NaN'), (1)) v(x)
--# rows
select array_agg(array_length(a, 1) order by array_upper(a, 1)), array_agg(array_lower(a, 1) order by array_upper(a, 1) desc), array_agg(cardinality(a) order by array_ndims(a), a) from (values ('[5:6]={1,2}'::int[]), ('{1,2,3}'), ('[-3:-3]={9}')) v(a)
--# rows
select a[5] is null, a[1] is null, a[1:0] is null, count(a[5]) over_none, count(a[1]) from (values (array[1, 2])) v(a) group by a
--# rows
select a, a = any (array[1, null, 3]), a in (1, 2.5, 3), a in (1, null), 1 in (a, a + 1), a not in (4, 5) from generate_series(1, 4) a order by a
--# rows
select to_char(x, '9.99EEEE'), to_char(x, 'FM999999999999999990.099999'), to_char(x, '9999999999999999999'), to_char(x, '0.9'), to_char(x, 'S9.9'), to_char(x, '9.9MI') from (values (1e15::float8), (999999999999999), (1e14), (999999999999999.9), (-1e15), (0), (0.05), (-0.04), (9.95)) v(x)
--# rows
select to_char(x, '9.99EEEE'), to_char(x, '99999999.999'), to_char(x, '99V99'), to_char(x, 'RN'), to_char(x, 'FMRN') from (values (1234567::float4), (999999), (0.5), (-0.5), (12.34), (3999), (4000)) v(x)
--# rows
select to_char(x, '9.99EEEE'), to_char(x, 'FM99999999.99999'), to_char(x, 'S0009.9'), to_char(x, '9G999D9'), to_char(x, '99PR'), to_char(x, 'SG99') from (values (0::numeric), (0.05), (-0.05), (9.95), (-9.995), (1000), (0.0001)) v(x)
--# rows
select btrim(repeat('x', n) || 'abc' || repeat('y', n), left('xyzuvwpqrstmnokjihg', n)), translate(repeat('abcdefghijklmnopqrs', 2), left('abcdefghijklmnopqrs', n), left('ABCDEFGHIJKLMNOPQRS', n - 1)), ltrim('ééabc', left('éàüöabxyzcd', n)), translate('éàüöabx', left('éàüöabxyzcd', n), 'eauo') from generate_series(1, 19) n order by n
--# rows
select to_char(now() at time zone 'UTC', 'TZ'), to_char(timestamptz '2024-01-01 00:00+00' at time zone 'UTC', 'OF|TZH|TZM|tz')
--# rows
select x::char(5) || '|', x::varchar(3)::char(5) = x::char(9), format('%s|%L|%I', x::char(4), x::char(4), x::char(4)) from (values ('ab '), ('ab'), ('')) v(x)
--# rows
select mode() within group (order by x), percentile_disc(array[0, 0.25, 0.5, 1]) within group (order by x), percentile_cont(array[0, 0.1, 0.25, 0.5, 0.9, 1]) within group (order by x) from generate_series(1, 11) x
--# rows
select make_interval(secs => -0.0), make_interval(days => 0), make_timestamp(-1, 1, 1, 0, 0, 0), make_date(-44, 3, 15), make_time(23, 59, 59.9999999)
--# rows
select make_date(0, 1, 1)
--# rows
select split_part('a,b,c', ',', -1), split_part('a,b,c', ',', -4), split_part('a,b,c', ',', 1), split_part('a,b,c', ',', 4), left('abc', 0), right('abc', 0), left('abc', -3), right('abc', -3), left('abc', -4)
--# rows
select split_part('a,b', ',', 0)
--# rows
select age(timestamp '2024-03-31', timestamp '2024-02-29'), age(timestamp '2024-02-29', timestamp '2024-03-31'), age(timestamp '2024-01-01', timestamp '2024-01-01'), age(timestamp '2024-01-01 00:00:01', timestamp '2024-01-01'), age(date '2020-02-29', date '2019-12-31')
--# rows
select (timestamp '2024-01-01', timestamp '2024-01-01') overlaps (timestamp '2024-01-01', timestamp '2024-01-02'), (timestamp '2024-01-03', timestamp '2024-01-01') overlaps (timestamp '2024-01-02', timestamp '2024-01-02'), (timestamp '2024-01-01', timestamp '2024-01-02') overlaps (timestamp '2024-01-02', timestamp '2024-01-03')
--# rows
select g, generate_series(1, g % 4), generate_series(1, 3) from generate_series(1, 9) g order by 1, 2, 3
--# rows
select x from generate_series(5.5, 1.0, -1.5) x
--# rows
select x from generate_series(timestamptz '2024-03-09 12:00+00', timestamptz '2024-03-12 12:00+00', '12:00', 'America/New_York') x
--# rows
select x from generate_series(timestamptz '2024-11-04 12:00+00', timestamptz '2024-11-01 12:00+00', '-1 day', 'America/New_York') x
--# rows
select interval '1.', interval '.5', interval '1. day', interval '.5 day'
--# rows
select to_timestamp('5', 'US'), to_timestamp('.5', '.US'), to_timestamp('123456', 'US'), to_timestamp('12', 'MS')
--# rows
select to_date('20240229', 'YYYYMMDD'), to_date('2024229', 'YYYYMMDD'), to_date('202402', 'YYYYMMDD'), to_date('2024 7', 'IYYY IW')
--# rows
select x from (values (1), (2), (null), (4)) l (x) where x not in (select y from (values (2), (3)) r (y)) order by x
--# rows
select x from (values (1), (2), (null), (4)) l (x) where x not in (select y from (values (2), (null)) r (y)) order by x
--# rows
select x from (values (1), (2), (null), (4)) l (x) where x not in (select y from (values (2), (null)) r (y) where y > 5) order by x
--# rows
select x, z from (values (1, 1), (2, 1), (null, 2), (4, 2), (null, 3)) l (x, z) where x not in (select y from (values (1, 1), (5, 2)) r (y, w) where w = z) order by x, z
--# rows
select x from (values (1), (0)) l (x) where 1 / x not in (select y from (values (2), (null)) r (y) where y > 5) order by x
--# rows
select a from (values (1), (2)) t (a) where a = any (array[a, (select y from (values (1), (2)) u (y))])
--# rows
select a from (values (1), (2)) t (a) where a <> all (array[a, (select 1 / y from (values (0)) u (y))])
--# rows
select x::int from (values (repeat(' ', 17) || '5'), ('-' || repeat('0', 17) || '7')) t (x)
--# rows
select a, c from t union all select x, y from u order by 1, 2
--# rows
select b from t union select z from u
--# rows
select b from t union all select z from u order by 1 nulls first
--# rows
select b from t intersect select z from u
--# rows
select b from t intersect all select z from u
--# rows
select z from u intersect all select b from t
--# rows
select b from t except select z from u
--# rows
select b from t except all select z from u
--# rows
select z from u except all select b from t
--# rows
select z from u except all select 30
--# rows
select z from u except select z from u
--# rows
select z from u except all select z from u
--# rows
select z from u intersect all select z from u
--# rows
select null union select null
--# rows
select null::int intersect select null
--# rows
select null::int except select null
--# rows
select null::int except all select null
--# rows
select x, z from u union select x, z from u
--# rows
select x, z from u union all select x, z from u union select x, null from u
--# rows
select x, z from u union select x, z from u union all select 6, 30
--# rows
select x, z from u intersect select 6, 30 union all select 6, 30
--# rows
select x, y, z from u except select 6, 'six', 30
--# rows
select a from t except select x from u except select 10
--# rows
select a from t except (select x from u except select 10)
--# rows
select 1 union select 1.0 union select 1.00
--# rows
select 1.0 union all select 1 union all select 2.50
--# rows
select e from t union select a from t
--# rows
select 'NaN'::float8 union select 'NaN' union select '-0' union select 0
--# rows
select 'a'::char(3) union select 'a  '::char(3) union select 'b'
--# rows
select 'a'::char(3) union select 'a'::text
--# rows
select g from t union select '2024-03-09'
--# rows ordered
select a from t union all select x from u order by a desc nulls last limit 5
--# rows ordered
select a from t union all select x from u order by a offset 3 limit 5
--# rows ordered
(select a from t order by a desc limit 2) union all (select x from u where x is not null order by x limit 2) order by 1
--# rows ordered
select a from t union all select 100 limit 2
--# rows
select count(*) from (select a, c from t union all select x, y from u) s
--# rows
select count(*), max(a) from (select a, c from t union all select x, y from u) s where a > 2
--# rows
select a, sum(n) from (select a, 1 n from t union all select x, 10 from u) s group by a having sum(n) > 1
--# rows
select * from (select a, c from t union all select x, y from u) s where a = 2
--# rows
select * from (select a, c from t union select x, y from u) s where a = 2
--# rows
select * from (select a from t except select x from u) s where a > 4
--# rows
select * from (select a from t intersect all select x from u) s where a > 4
--# rows
select * from (select a from t union all select x from u) s where a is null
--# rows
select * from (select a, random() < 2 r from t union all select x, true from u) s where r and a < 3
--# rows
select * from (select a + 1 p, c from t union all select x * 2, y from u) s where p % 2 = 0 and c <> 'six'
--# rows
select * from (select a, 'l' side from t union all select x, 'r' from u) s where side = 'r'
--# rows
select s.a, t.b from (select a from t union select x from u) s join t on t.a = s.a where s.a < 4
--# rows
select s.a, t.b from t left join (select x a from u union all select 5) s on t.a = s.a where t.a < 8
--# rows
select a from t where a in (select x from u union select 9)
--# rows
select a from t where a not in (select x from u where x is not null union all select 9)
--# rows
select a from t where a not in (select x from u union all select 9)
--# rows
select a, (select max(x) from (select x from u union all select 77) m) from t where a < 3
--# rows
select exists (select 1 from t where a = 99 union select x from u where x = 99)
--# rows
select exists (select 1 from t where a = 99 union all select x from u where x = 11)
--# rows
select array(select x from u where x < 3 union all select 9)
--# rows
select a from t union all select 1 / (a - a) from t where a > 100
--# rows
select sum(a) from t union select sum(x) from u union select null
--# rows
select count(*) from t union all select count(*) from u
--# rows
select x from generate_series(1, 1200) x except select x from generate_series(3, 1200) x
--# rows
select count(*) from (select x % 7 from generate_series(1, 1200) x intersect all select x % 5 from generate_series(1, 700) x) s
--# rows
select count(*) from (select x from generate_series(1, 700) x union select x from generate_series(500, 1200) x) s
--# rows
select generate_series(1, 3) union all select generate_series(2, 4)
--# rows
select a, generate_series(1, 2) from t where a < 3 union select 1, 1
--# rows
select from t union select from u
--# rows
select from t union all select from u
--# rows
select from t intersect select from u
--# rows
select from t except select from u
--# rows
select from t except select from u where x = 99
--# rows
select from t intersect all select from u
--# rows
select from t except all select from u
--# rows
select from t where a = 99 union select from u where x = 99
--# rows
select from t where a = 99 intersect select from u
--# rows
values (1, 'a'), (2, 'b') union values (2, 'b'), (3, null)
--# rows
values (1), (2), (2) except all values (2)
--# rows
select b[1], a from r union select 'z', '{9}'
--# rows
select f, count(*) from t group by f union all select null, count(*) from u
--# rows
select distinct z from u union all select distinct z from u
--# rows
select 1 union all select 1 / 0 limit 1
--# rows
select 1 union all select 1 / 0
--# rows
select iv from m union select '1 mon'
--# rows
select ht from m union all select null
--# rows
select k from s union all select a from t
--# rows
select v from s union select c from t
--# rows
select b, count(*) c from (select b from t where a < 5 union all select z from u) s group by b
--# rows
select (select a from t where a = 3 union select 3)
--# rows
select (select a from t union select 3)
--# rows
select x from u where exists (select 1 from t where t.a = u.x union select 1 where false)
--# rows
insert into u (x, y) select a, c from t where a < 3 union all select 50, 'new' returning x, y
--# rows
delete from t where a in (select x from u union select 9) returning a
--# rows
update t set b = 0 where a in (select x from u intersect select 6) returning a, b
--# rows
select a from t union select x from u offset -1
--# rows
select * from (select 1 union select 2)
--# rows
select * from (select 1.0 a except select 1.00) s where a::text = '1.0'
--# rows
select * from (select 1.0 a except all select 1.00) s where a::text = '1.0'
--# rows
select * from (select 0::float8 a except select '-0'::float8) s where a::text = '0'
--# rows
select * from (select 1.0 a intersect select 1.0) s where a::text = '1.0'
--# rows
select '5'::interval::interval year, interval '5' year, '1.25'::interval::interval(1), '7'::interval year
--# rows
select x, x is distinct from null, null is distinct from x, x is not distinct from null, null is not distinct from null from (values (1), (null)) t(x)
--# rows
with x as (select a, b from t where a < 6) select * from x order by a
--# rows
with x as (select a, b from t) select * from x where a = 3
--# rows
with x as (select a, b from t), y as (select a from x where b > 10) select * from y order by a
--# rows
with x as (select a, b from t) select p.a, q.b from x p join x q on p.a = q.a where p.a < 8 order by 1
--# rows
with x(m, n) as (select a, b from t) select n, m from x where m < 5 order by m
--# rows
with x(m) as (select a, b from t) select m, b from x where m < 5 order by m
--# rows
with x as (select 1 as v), y as (select v + 1 as v from x), z as (select v * 10 as v from y) select * from x, y, z
--# rows
with x as (select count(*) as n from t) select a, n from t, x where a < 4 order by a
--# rows
with x as (select a from t), x2 as materialized (select a from x where a > 2), x3 as not materialized (select a from x2 where a < 9) select (select count(*) from x2), (select sum(a) from x3), (select max(a) from x3)
--# rows
with t as (select a + 100 as a from t) select * from t order by a limit 3
--# rows
with x as (with y as (select a from t where a < 5) select a * 2 as a from y) select * from x order by 1
--# rows
with x as (select 1 as a) select * from (with x as (select 2 as a) select * from x) s, x
--# rows
with x as (select 1 as a) select (with y as (select a + 1 as a from x) select a from y), a from x
--# rows
with x as (select 1 as a), y as (with x as (select 5 as a) select a from x) select * from x, y
--# rows
with unused as (select 1 / 0 as q) select 1 as r
--# rows
with unused as (select a from t where 1 / (a - a) = 1) select count(*) from t
--# rows
with x as (select a, b from t where a < 8) select a from x where exists (select 1 from u where u.x = x.a) order by a
--# rows
with x as (select x from u) select a from t where a in (select x from x) order by a
--# rows
with x as (select x from u where x is not null) select a from t where a not in (select x from x) order by a
--# rows
with x as (select x from u) select a, (select count(*) from x) as n from t where a < 5 order by a
--# rows
with x as (select a, b from t union all select x, z from u) select count(*), sum(a), sum(b) from x
--# rows
with x as (select a from t) select a from x where a < 3 union select a + 1 from x where a < 3 order by 1
--# rows
with x as (select a, c from t order by a desc limit 3) select * from x order by a
--# rows
with x as (values (1, 'one'), (2, 'two')) select * from x order by 1
--# rows
with x(n, w) as (values (1, 'one'), (2, 'two')) select t.a, w from x join t on t.a = n order by 1
--# rows
with x as (select 1 as n) values ((select n from x)), (2)
--# rows
with x as (select distinct b from t) select count(*) from x
--# rows
with x as (select b, count(*) as n from t group by b) select * from x where n > 0 order by b nulls first limit 5
--# rows
with x as (select a, b, c, d, e from t) select count(*) from x
--# rows
with x as materialized (select a, b, c, d, e from t) select count(*) from x
--# rows
with x as materialized (select a, b, c, d, e from t) select x1.c, x2.b from x x1, x x2 where x1.a = x2.a and x1.a < 6 order by x2.a
--# rows
with x as (select 'lit' as v) select v || 'eral' as r from x
--# rows
with x as (select null as v) select v is null as r from x
--# rows
with x as (select a from t where a < 4) select * from x left join u on u.x = x.a order by 1, 2, 3
--# rows
with x as (select a from t where a < 4) select * from u right join x on u.x = x.a order by a, y
--# rows
with recursive x(n) as (select 1 union all select n + 1 from x where n < 10) select * from x
--# rows
with recursive x(n) as (select 1 union all select n + 1 from x where n < 3000) select count(*), sum(n), max(n) from x
--# rows
with recursive x(n) as (select 1 union select (n + 3) % 7 from x) select * from x order by n
--# rows
with recursive x(n) as (values (1) union all select n + 1 from x where n < 5) select n * n as s from x order by 1 desc
--# rows
with recursive x(n) as (values (1), (2), (2) union select n from x) select * from x order by 1
--# rows
with recursive x(n) as (values (1), (2), (2) union all select n + 10 from x where n < 20) select * from x order by 1
--# rows
with recursive x as (select a, b, 0 as depth from t where a = 1 union all select t.a, t.b, depth + 1 from x join t on t.a = x.a + 1 where depth < 6) select * from x order by a
--# rows
with recursive x as (select a, b, 0 as depth from t where a = 1 union all select t.a, t.b, depth + 1 from t join x on t.a = x.a + 1 where depth < 6) select a, depth from x order by a
--# rows
with recursive x as (select a, 0 as depth from t where a < 3 union all select t.a, depth + 1 from x, t where t.b = x.a * 10 and depth < 6) select a, depth from x order by a, depth
--# rows
with recursive x(a) as (select a from t where a = 1 union all select x.a + 1 from x where exists (select 1 from t where t.a = x.a + 1)) select * from x order by a
--# rows
with recursive x(a) as (select 1 union all select x.a + 1 from x where x.a in (select a from t)) select * from x order by a
--# rows
with recursive x(a) as (select 1 union all select x.a + 1 from x where x.a not in (select a from t where a > 4)) select * from x order by a
--# rows
with recursive x(n) as (select 1 union all select n + 1 from x), y as (select 5 as l) select n from x, y where n < 0 or l = 6 limit 0
--# rows
with recursive x(n) as (select 1 union all select n + 1 from x) select n from x limit 5
--# rows
with recursive x(n) as (select 1 union all select n + 1 from x) select n from x limit 3 offset 700
--# rows
with recursive y(id) as (select * from x where id < 5), x(id) as (select 1 union all select id + 1 from x where id < 8) select * from y order by 1
--# rows
with recursive x(n) as (select 1 union all select n + 1 from x where n < 4), y(m) as (select n from x union all select m * 10 from y where m < 100) select * from y order by 1
--# rows
with recursive x(n) as (select 1 union all select n + 1 from x where n < 4) select a.n, b.n as m from x a, x b where a.n < b.n order by 1, 2
--# rows
with recursive x(n) as (select 1 union all select n + (select count(*)::int from u) from x where n < 40) select * from x order by 1
--# rows
with recursive x(n) as (select 1 union all select * from (with w as (select 2 as k) select n * k from x, w where n < 50) s) select * from x order by 1
--# rows
with recursive x(n) as (select 1 union all select * from (with recursive w(k) as (select 1 union all select k + 1 from w where k < 3) select n + 10 * k from x, w where n < 20) s) select * from x order by 1
--# rows
with recursive x(n) as (with w(k) as (select 3) select k from w union all select n + k from x, w where n < 20) select * from x order by 1
--# rows
with recursive x(n) as (with w(k) as (select 3) select k from w union all select n + p.k + q.k from x, w p, w q where n < 20) select * from x order by 1
--# rows
with recursive x(n, s) as (select 1, 'a'::text union all select n + 1, s || 'b' from x where n < 5) select * from x order by 1
--# rows
with recursive x(n, s) as (select 1, null::int union select n + 1, s from x where n < 4) select * from x order by 1
--# rows
with recursive x as (select a, array[a] as path from t where a = 1 union all select t.a, path || t.a from x join t on t.a = x.a + 2 where t.a <> all (path)) select * from x order by a
--# rows
with recursive x(n) as (select 1 union all (select 2 from x where n < 2 union all select 3 where false)) select * from x order by 1
--# rows
with recursive x(n) as (select a from t where false union all select n + 1 from x) select * from x
--# rows
with recursive x(n) as (select 1 union all select n + 1 from x where n < 6) select sum(n) filter (where n > 2), avg(n) from x
--# rows
with recursive x(n) as (select 1 union all select n + 1 from x where n < 6), z as (select max(n) as m from x) select * from z
--# rows
with recursive x(n) as (select 1 union all select n + 1 from x where n < 6) select a from t where a in (select n from x) order by a
--# rows
with recursive x(n) as (select 1 union all select generate_series(n, n + 1) + 1 from x where n < 4) select * from x order by 1
--# rows
with recursive x(n) as (select 1 union all select max(m) from (select n + 1 as m from t, u) s where false) select 1
--# rows
with recursive x as (select 1 as a), y as (select a + 1 as a from x) select * from x, y
--# rows
select * from (with x as (select a from t) select a from x where a < 3) s order by a
--# rows
select a from t where a in (with x as (select x from u) select x from x) order by a
--# rows
select a, (with w as (select max(x) as m from u) select m from w) as m from t where a < 4 order by a
--# rows
select a from t where exists (with w as (select x from u where x = t.a) select 1 from w) order by a
--# rows
select a from t where not exists (with w as (select x from u) select 1 from w where x = t.a) order by a
--# rows
(with x as (select 1 as a) select a from x) union all (with x as (select 2 as a) select a from x) order by 1
--# rows
with x as (select a, b from t where a < 5) select x.*, y.* from x x join (select a as c from x) y on x.a = y.c order by 1
--# rows
with x as (select a, sum(b) as s from t group by a) select x.a, s from x join t using (a) where x.a < 5 order by 1
--# rows
with x as (select a as same, a as same2 from t where a < 3) select * from x order by 1
--# rows
with x as (select a, a + b as ab from t) select ab from x where a = 2 or ab is null order by 1
--# rows
with a as (select a from t where a < 6), b as (select a from a where a > 1), c as (select a from b where a > 2) select a.a, b.a as b, c.a as c from a left join b on a.a = b.a left join c on b.a = c.a order by 1
--# rows after=t
with x as (select a + 100 as a, b from t where a < 4) insert into t (a, b) select a, b from x returning a, b
--# rows after=u
with x as (select 1 as v) insert into u values ((select v from x), 'w', 3) returning x, y, (select v + 1 from x) as v
--# rows after=t
with x as (select a from t where a < 3) update t set b = (select max(a) from x) where a in (select a from x) returning a, b
--# rows after=t
with x as (select a from t where a < 3) delete from t where a in (select a from x) returning a
--# rows after=t
with recursive x(n) as (select 201 union all select n + 1 from x where n < 204) insert into t (a, b) select n, n * 2 from x returning a, b
--# rows after=t
insert into t (a, b) with x as (select 301 as k, 5 as v) select k, v from x returning a, b
--# rows
with recursive x(n) as (select 1 union all (select s.v from (with y as materialized (select n from x) select y.n*10+v as v from generate_series(1,3) v, y where y.n<100 order by 1 limit (select case when max(n)=1 then 1 end from y)) s)) select n from x
--# rows
with recursive x(n) as (select 1 union all (select s.v from (with y as materialized (select n from x) select y.n*10+v as v from generate_series(1,3) v, y where y.n<100 order by 1 limit (select case when max(n)=1 then 1 else 2 end from y)) s)) select n from x
--# rows
select a, c::tsvector v from t where c is null or c <> '' order by c::tsvector desc, a
--# rows
select a from t where c @@ 'apple' order by a
--# rows
select a, to_tsvector(c) @@ 'appl | cherri', to_tsvector(3748::oid::regconfig, c), to_tsquery(12368::oid::regconfig, c), c @@ to_tsquery('!banana') from t
--# rows
select to_tsvector(3748::oid::regconfig, c) v, count(*), min(a) from t group by v
--# rows
select distinct plainto_tsquery(3748::oid::regconfig, c) from t
--# rows
select x.a, y.a from t x join t y on to_tsvector(x.c) = to_tsvector(y.c)
--# rows
select x.a, y.a from t x join t y on plainto_tsquery(x.c) = plainto_tsquery(y.c) and x.a < y.a
--# rows
select a, ts_rank(to_tsvector(c || ' and apple pie'), 'appl | pie:*'), ts_rank_cd(to_tsvector(c || ' and apple pie'), 'appl & pie', a) from t
--# rows
select array_agg(to_tsvector(c) order by a), string_agg(to_tsvector(c)::text, ',' order by a) from t
--# rows
select a, setweight(to_tsvector(c), 'B') || to_tsvector(3748::oid::regconfig, y), length(to_tsvector(y)) from t join u on t.a = u.x
--# rows
select a, tsvector_to_array(to_tsvector(c)), ts_delete(to_tsvector(c), 'appl'), ts_filter(setweight(to_tsvector(c), 'a'), '{A}') from t
--# rows
select 'a'::tsquery = 'a:B', 'a'::tsquery < 'b', 'a & b'::tsquery @> c::tsquery, numnode(c::tsquery), querytree(c::tsquery) from t where c <> ''
--# rows
select y::tsquery from u where y::tsquery in (select 'one'::tsquery union all select 'two:A')
--# rows
select v from (select 'a:1'::tsvector v union select 'a:2' union select 'a:1') s
--# rows
select max(to_tsvector(c)::text), count(distinct to_tsvector(c)) from t
--# rows
select case when a > 5 then to_tsvector(c) else ''::tsvector end, nullif(to_tsvector(c), 'appl:1'), coalesce(to_tsvector(c), 'none') from t
--# rows
select to_tsvector(b[1]) @@ 'b', array_to_tsvector(b) from r where k < 4
--# rows
select to_tsvector(json_build_object('a', c)), jsonb_to_tsvector(3748::oid::regconfig, jsonb_build_array(c, a), '["string", "numeric"]') from t
--# rows
select c::tsquery <-> 'x', tsquery_phrase(c::tsquery, 'x', 2), c::tsquery || 'x', c::tsquery && 'x', !! c::tsquery from t where c <> ''
--# rows
select a, ts_headline(c, 'appl | fox | b'), ts_headline(3748::oid::regconfig, c || ' and an apple a day', plainto_tsquery('apple day'), 'MaxFragments=2, MaxWords=5, MinWords=1, StartSel="<", StopSel=">"') from t
--# rows
select ts_headline(json_build_object('a', c, 'b', json_build_array(a, c)), 'a | b'), ts_headline(jsonb_build_array(c, a, true), 'a | b', 'HighlightAll=true') from t
--# rows
select ts_rewrite(c::tsquery && 'q', 'q', 'r | s'), ts_rewrite(c::tsquery, c::tsquery, '') from t where c <> ''
--# rows
select a, p.* from t, ts_parse('default', t.c || ' http://a.example/b?c=1 x-y') p
--# rows
select a, p.* from t left join lateral ts_parse(3722, t.c) p on p.tokid = 1
--# rows
select count(*), max(alias), min(description) from ts_token_type('default')
--# rows
select * from ts_token_type(3722) where tokid between 3 and 9
--# rows
select a, alias, token, dictionaries[1]::oid, cardinality(dictionaries), dictionary::oid, lexemes from t, ts_debug(t.c || ' the fox-hounds 42')
--# rows
select * from t, ts_debug(null, t.c)
--# rows
select a, l.* from t, unnest(setweight(to_tsvector(t.c || ' a apple pie apple'), 'B') || 'plain') with ordinality as l(lexeme, at, weight, n)
--# rows
select * from unnest('a:1A,2 b'::tsvector, array[1, 2, 3], 'z'::tsvector)
--# rows
select sum(cardinality(positions)) from t, unnest(to_tsvector(t.c)) u where 'A' <> all (weights)
--# rows
select a, row_number() over (order by a) from t
--# rows
select a, b, rank() over (partition by f order by b), dense_rank() over (partition by f order by b), percent_rank() over (partition by f order by b), cume_dist() over (partition by f order by b) from t
--# rows
select a, b, rank() over (order by b desc nulls last), rank() over (order by b desc) from t
--# rows
select a, ntile(3) over (order by a), ntile(4) over (order by a desc), ntile(100) over (order by a), ntile(null) over (order by a) from t
--# rows
select ntile(0) over () from t
--# rows
select ntile(a - 1) over (order by a) from t
--# rows
select ntile(0) over () from t where a > 100
--# rows
select a, lag(b) over (order by a), lead(b) over (order by a), lag(b, 2) over (order by a), lead(b, 0) over (order by a), lag(b, -1) over (order by a) from t
--# rows
select a, lag(b, a % 3, a) over (order by a), lead(c, 2, 'none') over (order by a), lead(d, 1, 0) over (order by a) from t
--# rows
select a, lag(a, null) over (order by a), lag(a, null, 5) over (order by a), lag(a, 20, -a) over (order by a), lead(a, 2147483647, 7) over (order by a) from t
--# rows
select a, lag(a, 1, 2.5) over (order by a) from t
--# rows
select a, first_value(c) over (partition by b order by a), last_value(c) over (partition by b order by a), nth_value(c, 2) over (partition by b order by a) from t
--# rows
select a, nth_value(a, a - 3) over (order by a) from t where a > 3
--# rows
select a, nth_value(a, 0) over (order by a) from t
--# rows
select a, nth_value(a, null) over (order by a), nth_value(a, 3) over (), nth_value(a, 30) over () from t where a < 5
--# rows
select a, sum(b::int8) over (order by a), count(b) over (order by a), count(*) over (order by a), avg(b) over (order by a) from t
--# rows
select a, min(b) over (order by a), max(b) over (order by a), min(c) over (order by a), max(c) over (order by a) from t
--# rows
select a, sum(d) over (order by a rows between 1 preceding and 1 following), avg(d) over (order by a rows between 1 preceding and 1 following), sum(e) over (order by a rows 2 preceding) from t where a not in (5, 8)
--# rows
select a, sum(d) over (order by a rows between 2 following and 3 following), count(*) over (order by a rows between 3 preceding and 2 preceding) from t
--# rows
select a, sum(e) over (order by a rows between 1 preceding and current row), avg(e) over (order by a rows between current row and unbounded following) from t
--# rows
select a, min(b) over (order by a rows between 2 preceding and 1 following), max(d) over (order by a rows between 1 following and 3 following), min(g) over (order by a rows between 2 preceding and 1 preceding) from t
--# rows
select a, b, sum(a) over (order by b range between unbounded preceding and current row), sum(a) over (order by b rows unbounded preceding exclude ties) from t where b <> 20
--# rows
select a, b, count(*) over (order by b range between current row and unbounded following) from t
--# rows
select a, b, count(*) over (order by b groups between 1 preceding and 1 following), min(a) over (order by b groups between 1 preceding and current row exclude current row), max(a) over (order by b groups between 1 following and 2 following) from t
--# rows
select a, b, count(*) over (order by b groups between unbounded preceding and 1 following exclude group), sum(a) over (order by b groups between current row and current row exclude ties), sum(a) over (order by b groups 1 preceding exclude current row) from t
--# rows
select a, b, count(*) over (order by b range between 10 preceding and 10 following), sum(a) over (order by b desc range between 10 preceding and 5 following) from t
--# rows
select a, b, array_agg(a) over (order by b range between 10 preceding and current row exclude ties) from (select * from t order by a offset 0) t where b is null or b <> 20
--# rows
select a, h, count(*) over (order by h range between 100 preceding and 100 following), count(*) over (order by h nulls first range between 1 following and unbounded following) from t
--# rows
select a, h, count(*) over (order by h range between 9223372036854775807 preceding and 9223372036854775807 following) from t
--# rows
select k, count(*) over (order by k range between 1 preceding and 1 following), count(*) over (order by k range between 65536::int8 preceding and 2::int2 following) from s
--# rows
select a, d, count(*) over (order by d range between 1.5 preceding and 1.5 following), sum(d) over (order by d desc range between 2 preceding and current row) from t
--# rows
select a, e, count(*) over (order by e range between 1.5 preceding and 1.5 following), count(*) over (order by e range between 'infinity' preceding and 0 following) from t
--# rows
select a, e, count(*) over (order by e range between 'nan' preceding and 0 following) from t
--# rows
select a, g, count(*) over (order by g range between '2 mons' preceding and '1 day' following), min(a) over (order by g desc range between '1 year' preceding and current row) from t where a not in (7, 8)
--# rows
select a, g, count(*) over (order by g range between '1 day' preceding and '1 day' following) from t
--# rows
select k, h, count(*) over (order by h range between '2:00' preceding and '1:00' following) from m
--# rows
select k, ht, count(*) over (order by ht range between '2:00' preceding and '1:00' following) from m
--# rows
select k, z, count(*) over (order by z range between '1 day' preceding and '100 years' following) from m where k <> 7
--# rows
select k, g, count(*) over (order by g range between 'infinity' preceding and 'infinity' following) from m
--# rows
select k, iv, count(*) over (order by iv range between '1 day' preceding and '1 mon' following) from m
--# rows
select k, w, count(*) over (order by w range between '1 second' preceding and current row) from s
--# rows
select a, count(*) over (order by g range between '-1 day' preceding and current row) from t
--# rows
select a, count(*) over (order by b range between -1 preceding and current row) from t
--# rows
select a, count(*) over (order by b rows between -1 preceding and current row) from t
--# rows
select a, count(*) over (order by b rows between current row and -1 following) from t
--# rows
select a, count(*) over (order by b rows null preceding) from t
--# rows
select a, count(*) over (order by b groups between current row and null following) from t
--# rows
select a, count(*) over (order by b range between current row and null following) from t
--# rows
select a, count(*) over (order by b rows null preceding) from t where a > 100
--# rows
select a, row_number() over (order by a rows null preceding) from t
--# rows
select a, row_number() over w, sum(a) over (w rows between 1 preceding and current row), sum(a) over w from t window w as (partition by f order by a)
--# rows
select a, count(*) over w2, sum(a) over w1 from t window w1 as (partition by b), w2 as (w1 order by a)
--# rows
select a, b, sum(count(*)) over (order by b), rank() over (order by sum(a) desc, b) from t group by b, a
--# rows
select b, count(*), sum(count(*)) over (), sum(sum(a)) over (order by b), avg(count(*)) over (partition by count(*) > 1) from t group by b
--# rows
select b, sum(sum(a)) over (order by b) from t group by b having count(*) > 1 order by b
--# rows
select x, count(*) over () from u where x > 100
--# rows
select count(*) over () from t limit 3
--# rows
select distinct count(*) over (partition by b) from t
--# rows
select distinct b, count(*) over (partition by b) as n from t order by n, b
--# rows ordered
select a, row_number() over (order by b, a) as rn from t order by rn desc
--# rows ordered
select a, b from t order by rank() over (order by b), a desc
--# rows ordered
select a from t order by row_number() over (order by a desc) limit 3
--# rows ordered
select a, sum(a) over (order by a) from t order by a limit 4 offset 2
--# rows
select a from (select a, row_number() over (partition by b order by a) as rn from t) s where rn = 1
--# rows
select a, n from (select a, b, count(*) over (partition by b) as n from t) s where b = 20
--# rows
select a, n from (select a, b, count(*) over (partition by b order by a) as n from t) s where b = 20 and a > 2
--# rows
select a, n from (select a, b, count(*) over (partition by b) as n, sum(a) over (partition by f) as m from t) s where b = 20
--# rows
select count(*) from (select row_number() over (order by a) from t) s
--# rows
select b, n from (select b, sum(a) over (partition by b) as n, lag(a) over (order by c, a) from t) s
--# rows
select a, x, count(*) over (partition by x), row_number() over (partition by a order by z, y) from t join u on a = x
--# rows
select a, count(*) filter (where b = 20) over (order by a), sum(a) filter (where f) over (partition by b), array_agg(a) filter (where a > 3) over (order by a rows 2 preceding) from t
--# rows
select a, string_agg(c, ',') over (order by a), array_agg(b) over (order by a rows between 1 preceding and 1 following), bool_or(f) over (order by a), bool_and(f) over (order by a rows 1 preceding) from t
--# rows
select a, string_agg(c, ',') over (order by a rows between 2 preceding and current row exclude current row) from t
--# rows
select a, stddev(b::float8) over (order by a rows between 3 preceding and current row), var_pop(a) over (order by a rows between 2 preceding and 2 following), corr(a, b) over (order by a rows between 4 preceding and current row) from t where b < 1000000 or b is null
--# rows
select a, bit_and(a) over (order by a rows 1 preceding), bit_or(a) over (order by a), bit_xor(a) over (order by a rows between 2 preceding and current row) from t
--# rows
select a, sum(a) over (order by a) + sum(a) over (order by a desc), sum(a) over () - a from t
--# rows
select a, case when row_number() over (order by a) % 2 = 0 then 'even' else 'odd' end from t
--# rows
select a, coalesce(lag(c) over (order by a), 'start') || '-' || coalesce(c, '?') from t
--# rows
select a, sum(a + 1) over (order by a + 1), rank() over (order by abs(b - 15), a) from t where b < 100
--# rows
select a, first_value(a) over (partition by a % 3 order by a desc), a % 3 from t
--# rows
select row_number() over (order by a), generate_series(1, 2) from t where a < 3
--# rows
select generate_series(1, 3) as g, row_number() over (order by generate_series(1, 3))
--# rows
select g, sum(g) over (order by g desc) from generate_series(1, 5) g
--# rows
select g, sum(g) over (order by g rows between (select 1) preceding and (select 2) following) from generate_series(1, 6) g
--# rows
select row_number() over ()
--# rows
select sum(1) over (), count(*) over (), lag(5) over (), first_value('x'::text) over ()
--# rows
select row_number() over () from t where false
--# rows
select a, rank() over (order by 'x'), rank() over (partition by 1 order by a), rank() over (order by a, a, a desc) from t
--# rows
select a, b, sum(a) over (partition by b, b order by b) from t
--# rows
select a, b, sum(a) over (partition by b order by b range between 0 preceding and 0 following) from t
--# rows
select row_number() over (order by a) from t union all select count(*) over () from u
--# rows
with w as (select a, row_number() over (order by a desc) as rn from t) select x.a, y.a from w x join w y on x.rn = y.rn + 1
--# rows
with recursive r as (select 1::int8 as n, 1::int8 as d union all select n + row_number() over (order by n), d + 1 from r where d < 5) select * from r
--# rows
select a, (select sum(x) over (order by x) from u where x is not null order by 1 desc limit 1) from t where a < 3
--# rows
select a from t where a in (select rank() over (order by x) from u)
--# rows
select a from t where a = any (select row_number() over (order by x) from u where z = 20)
--# rows
select a, last_value(b) over (partition by f order by b, a range between unbounded preceding and unbounded following) from t
--# rows
select a, first_value(b) over (order by a rows between 2 following and 4 following), last_value(b) over (order by a rows between 3 preceding and 2 preceding), nth_value(b, 2) over (order by a rows between 2 preceding and 2 following exclude current row) from t
--# rows
select a, first_value(a) over (order by b groups between 1 preceding and 1 following exclude group), last_value(a) over (order by b, a groups between 1 preceding and 1 following exclude ties) from t where b is not null
--# rows
select k, sum(k) over (order by k rows between 1 preceding and current row) from s
--# rows
select k, sum(iv) over (order by k rows between 1 preceding and current row) from m where k in (1, 2, 3, 6)
--# rows
select k, avg(iv) over (order by k) from m where k in (1, 2, 3, 6)
--# rows
select k, max(z) over (order by k rows 1 preceding), min(h) over (order by k), max(ht) over (order by k rows between current row and 1 following), min(iv) over (order by k rows 1 preceding) from m
--# rows
select k, lag(a) over (order by k), lead(b) over (order by k), first_value(d) over (order by k rows 1 preceding), array_agg(k) over (partition by a) from r
--# rows
select k, rank() over (order by a), max(a) over (order by k rows 1 preceding) from r where k <> 5 and k <> 6
--# rows
select a, sum(b) over (order by a) from t
--# rows
select a, sum(h) over (order by a rows between 1 preceding and current row) from t
--# rows
select a, sum(h / 2) over (order by a rows between 1 preceding and current row) from t
--# rows
select a, percent_rank() over (partition by a), cume_dist() over (partition by a) from t where a < 3
--# rows
select a, count(*) over (partition by b order by c) from t
--# rows
select a, 1 / (row_number() over (order by a) - 3) from t
--# rows
select a, sum(1 / (a - 3)) over (order by a) from t
--# rows
select a, rank() over w from t where a < 5 window w as (order by b), unused as (partition by c order by d)
--# rows
select max(rn) from (select row_number() over (partition by b order by a) as rn, b from t) s group by b
--# rows
select a, rn from (select a, row_number() over (order by a) as rn from t) s where rn <= 3
--# rows
select a, rn from (select a, b, rank() over (partition by b order by a) as rn from t) s where rn < 2 and a > 1
--# rows
select a, count(*) over (order by a range between 2 preceding and 1 following exclude current row), count(*) over (order by a desc range between 2 preceding and 1 following exclude group) from t
--# rows
select a, s from (select a, sum(b) over (partition by a % 3) s, row_number() over (partition by a % 3 order by b, a) r from t) q order by a
--# rows
select a, s from (select a, sum(a) over (partition by a % 3 order by b) s, row_number() over (partition by a % 3 order by b, a) r from t) q order by a
--# rows
select a, s from (select a, count(*) over (partition by a % 3) s, rank() over (partition by a % 3 order by b) r, rank() over (order by b) from t) q order by a
--# rows
select a, x from (select a, sum(a) over (order by b) x, sum(a) over (order by b, a) y, sum(a) over (order by b, a, e) z from t) q order by a
--# rows
select a, y from (select a, sum(a) over (order by b) x, sum(a) over (order by b, a) y, sum(a) over (order by b, a, e) z from t) q order by a
--# rows
select a, sum(b) over (order by a rows 1 preceding), count(*) over (order by a rows 1 preceding) from t
--# rows
select a, sum(b) over (partition by a % 3), count(*) over (partition by a % 3) from t
--# rows
select a, stddev(b) over (order by a rows 2 preceding), var_pop(d) over (order by a rows 3 preceding), stddev_pop(d) over (order by a rows between 2 preceding and 1 following) from t
--# rows
select a, bool_and(b > 10) over (order by a rows 2 preceding), bool_or(b > 40) over (order by a rows 2 preceding), every(b > 5) over (order by a rows between 1 following and 2 following) from t
--# rows
select a, sum(make_interval(days => b)) over (order by a rows 2 preceding), avg(make_interval(hours => a)) over (order by a rows between 1 preceding and 1 following) from t
--# rows
select a, sum(x) over (order by a rows 1 preceding) from (select a, case a when 2 then 'infinity' when 5 then '-infinity' else '1 day' end::interval x from t where a <> 6) s
--# rows
select a, sum(b::money) over (order by a rows 1 preceding), sum(nullif(a, 3)::money) over (order by a rows between 1 preceding and 1 preceding) from t
--# rows
select a, string_agg(case when a % 3 = 0 then a::text end, ',') over (order by a), string_agg(a::text, '+') over (order by a rows 2 preceding), string_agg(a::text, '-') filter (where a % 2 = 0) over (order by a rows between 2 preceding and 1 following) from t
--# rows
select a, array_agg(a) filter (where a % 4 = 0) over (order by a), array_agg(b) over (order by a rows 1 preceding), array_agg(a) filter (where a > 3) over (order by a rows between 1 preceding and 1 following) from t
--# rows
select a, array_agg(a) over (partition by a % 2 order by a), array_agg(b) over (partition by a % 2), string_agg(b::text, ',') filter (where false) over () from t
--# rows
select a, max(a::text) over (order by a rows 2 preceding), min(a::text) over (order by a rows between 1 preceding and 2 following) from t
--# rows
select a, json_agg(a) over (order by a rows 1 preceding), json_object_agg(a, b) over (order by a rows 1 preceding) from t
--# rows ordered
select g, bit_or(g::bit(4)) over (order by g rows current row), bit_xor(g::bit(4)) over (order by g rows 1 preceding), bit_and(g::bit(4)) over (partition by g % 2) from generate_series(1,6) g order by g
--# rows after=t
update t set b = u.z from u where t.a = u.x and u.y <> 'deux'
--# rows after=t
update t set b = u.z, c = u.y || t.c from u where t.a = u.x and u.x = 1 returning t.a, u.y, c, x, z
--# rows after=t
update t as q set b = q.b + v.n from (values (1, 100), (3, 300), (99, 1)) v(k, n) where q.a = v.k returning *
--# rows after=t
update t set b = u.z from u where t.b = 20 and u.x = 6
--# rows after=t
update t set c = 'x' from u where t.b = u.z and u.x in (1, 11) returning a, c
--# rows after=t
update t set b = 0 from u
--# rows after=t
update t set b = x.b from t x where x.a = t.a + 1 returning t.a, t.b, x.b, x.c
--# rows after=t
update t set h = s.k, c = s.v from u left join s on u.x = s.k where t.a = u.x and (u.y is null or u.y in ('one', 'two', 'six')) returning t.a, u.x, s.k, s.v
--# rows after=t
update t set b = w.n from (select x, count(*)::int as n from u group by x) w where w.x = t.a and w.n > 1 returning a, w.*
--# rows after=t
update t set b = (select max(z) from u) + s.k from s where s.k = t.a returning a, b
--# rows after=t
update t set b = 5 from u where t.a = u.x and exists (select from s where s.k = t.a and s.v = 'a') returning a, b, y
--# rows after=t
update t set b = 5 from u where t.a = u.x and not exists (select from s where s.k = u.x) returning a, x
--# rows after=t
update t set b = g from generate_series(3, 5) g where t.a = g returning a, b, g
--# rows after=t
with n as (select x, max(z) as z from u group by x) update t set b = n.z from n where n.x = t.a returning a, b, n.z, (select count(*) from n)
--# rows after=t
update t set a = t.a + 100, b = u.z from u where t.a = u.x and u.x in (1, 3, 6) returning t.a, x, z
--# rows after=t
update t set b = 1 from u where false returning u.x, t.a
--# rows after=t
update t set b = u.x from u, s where t.a = u.x and s.k = u.x and s.k = 1 returning t.a, u.x, s.k
--# rows after=t
update t set b = u.x from u join s on s.k = u.x where t.a = u.x and u.y = 'one' returning *
--# rows after=t
delete from t using u where t.a = u.x
--# rows after=t
delete from t using u where t.a = u.x and u.x < 3 returning t.a, t.c, u.x
--# rows after=t
delete from t using u, s where t.a = u.x and s.k = u.x returning t.a, k, v
--# rows after=t
delete from t using t x where t.b = x.b and t.a > x.a
--# rows after=t
delete from t using u left join s on s.k = u.z where t.a = u.x and s.k is null and u.x <> 2 returning a, x, s.*
--# rows after=t
delete from t using u
--# rows after=t
delete from t q using (select x from u where z = 10) w where q.a = w.x returning q.a, w.x, q.b + w.x as s
--# rows after=t
with n as materialized (select x from u where z = 30) delete from t using n where n.x = t.a returning a, n.x
--# rows after=t
delete from t using generate_series(1, 4) g where g = t.a and t.b > (select min(z) from u) returning a, g
--# rows after=u
update u set z = t.b from t where t.a = u.x and t.a <> 2
--# rows after=u
delete from u using t where t.a = u.x and t.a in (2, 6)
--# rows after=s
update s set v = t.c from t where t.a = s.k and t.a < 3 returning k, v, w, t.d
--# rows after=t
update t set b = 1/(u.x - 1) from u where t.a = u.x and u.x = 1
--# rows after=s
update s set k = null from t where t.a = s.k and t.a = 1
--# rows after=t
update t set a = 5 from u where t.a = u.x and u.x = 1
--# rows
select a, (select max(z) from u where x = t.a) from t
--# rows
select a, (select count(*) from u where u.x < t.a and u.z > t.b) as n from t
--# rows
select a, (select y from u where x = t.a) from t
--# rows
select a, (select y from u where x = t.a order by y limit 1) from t
--# rows
select a, (select b from t i where i.a = t.a + 1) from t order by (select c from t i where i.a = t.b / 10), a
--# rows
select a, exists (select 1 from u where x = a), not exists (select from u where x = a and z > 10) from t
--# rows
select a, exists (select sum(z) from u where x = a), exists (select sum(z) from u where x = a having count(*) > 0) from t
--# rows
select a, exists (select 1 from u where x = a limit 0), exists (select 1 from u where x = a offset 1) from t
--# rows
select a, a in (select x from u), a not in (select x from u), a in (select x from u where x is not null) from t
--# rows
select a, b in (select z from u where x = a), b not in (select z from u where x = a) from t
--# rows
select a, a in (select x from u where false), null in (select x from u where false), null::int4 in (select x from u) from t
--# rows
select a, h in (select x from u), a::int8 in (select z from u), d in (select x from u), e in (select z from u) from t
--# rows
select c, c in (select y from u), c::varchar(3) in (select y from u), c in (select v from s) from t
--# rows
select a, b > any (select z from u where x = a), b < all (select z from u where x <> a), b = all (select z from u where x = a) from t
--# rows
select a, b >= all (select z from u where z is not null), b <> all (select z from u) from t
--# rows
select a, b > some (select null::int4), b > all (select null::int4), b > all (select 1 where false) from t
--# rows
select a, c like any (select y || '%' from u where y is not null), c ~ all (select 'a') from t
--# rows
select a from t where b > all (select z from u where z < 20) order by 1
--# rows
select a from t where not b > all (select z from u where z < 20) order by 1
--# rows
select a from t where a <> all (select x from u where x is not null) order by 1
--# rows
select a from t where a <> all (select x from u) order by 1
--# rows
select a from t where not (a = all (select x from u where x = t.a)) order by 1
--# rows
select a, (a, b) in (select x, z from u), (a, b) not in (select x, z from u) from t
--# rows
select a from t where (a, b) in (select x, z from u) order by 1
--# rows
select a from t where (a, b) not in (select x, z from u) order by 1
--# rows
select a from t where (a, b) not in (select x, z from u where x is not null and z is not null) order by 1
--# rows
select a, (a, b) = any (select x, z from u where x < t.b), (a, b) <> any (select x, z from u), (a, b) <> all (select x, z from u), (a, b) = all (select x, z from u where x = a) from t
--# rows
select a, row(a, c) in (select x, y from u) from t
--# rows
select a, array(select z from u where x = t.a order by z) from t
--# rows
select a, array(select a + g from generate_series(1, 3) g) from t where a < 4
--# rows
select a, array(select y from u where x = t.a and false) from t where a < 3
--# rows
select a from t where exists (select 1 from u where x = a) or b = 20 order by 1
--# rows
select a from t where not (exists (select 1 from u where x = a) and b = 20) order by 1
--# rows
select a from t where (exists (select 1 from u where x = a)) is not false and a < 5 order by 1
--# rows
select a, case when exists (select 1 from u where x = a) then 'yes' else (select min(y) from u where x > a) end from t
--# rows
select a, coalesce((select max(z) from u where x = a), (select min(x) from u where z > t.b), -1) from t
--# rows
select a, (select (select max(u2.z) from u u2 where u2.x = u1.x and u2.z > t.b) from u u1 where u1.x = t.a limit 1) from t
--# rows
select a, (select count(*) from u where u.x in (select i.a from t i where i.b = t.b)) from t
--# rows
select a, (select count(*) from u where exists (select 1 from t i where i.a = u.x and i.b < t.b)) from t
--# rows
select a, (select string_agg(y, ',' order by y) from u join s on s.k = u.x where u.x >= t.a) from t
--# rows
select a, (select max(q.n) from (select x, count(*) as n from u where z > t.b group by x) q) from t
--# rows
select a, (select sum(x) from (select x from u where x < t.a union all select z from u where z = t.b) q) from t
--# rows
select a, (select x from u where x > t.a order by x limit 1 offset (select count(*) from s where k = t.a)) from t
--# rows
select a, (select count(*) from u where x = t.a limit t.a - 1) from t
--# rows
select a, (select x from u where x is not null order by x limit greatest(t.a - 9, 0) offset t.a) from t
--# rows
select b, count(*), (select max(y) from u where z = t.b) from t group by b
--# rows
select b, sum(a), sum((select count(*) from u where x = t.a)) from t group by b
--# rows
select b, sum(a) from t group by b having sum(a) in (select x from u) or b > (select avg(z) from u where z < t.b) order by 1
--# rows
select b, max((select max(y) from u where x = t.a)) filter (where exists (select 1 from u where x = a)) from t group by b
--# rows
select (select count(*) from u where x = t.a) as n, count(*) from t group by 1 order by 1
--# rows
select a from t order by (select count(*) from u where x = t.a) desc, a
--# rows
select distinct (select count(*) from u where x = t.a) from t
--# rows
select t.a, l.y from t, lateral (select y from u where x = t.a) l
--# rows
select t.a, l.y, l.n from t left join lateral (select y, z + t.a as n from u where x = t.a) l on true
--# rows
select t.a, l.y from t left join lateral (select y from u where x = t.a order by y limit 1) l on true
--# rows
select t.a, l.y from t left join lateral (select y from u where x = t.a order by y limit 1) l on l.y > 'p' and t.a > 1
--# rows
select t.a, l.* from t cross join lateral (select count(*) as n, max(z) as m from u where x <= t.a) l
--# rows
select t.a, l.* from t join lateral (select count(*) as n, max(z) as m from u where x <= t.a) l on l.n = t.a or l.m = t.b
--# rows
select t.a, l.* from t join lateral (select count(*) as n from u where x <= t.a) l on l.n > 1 where t.b = 20 and l.n < 6
--# rows
select t.a, v.* from t, lateral (values (t.a), (t.b), (null)) v(q) where a < 4
--# rows
select t.a, q from t, lateral (select t.a + 1 as q union all select t.b union all select x from u where x = t.a) l where t.a < 5
--# rows
select t.a, l.k, m.x from t, lateral (select k from s where k = t.a) l, lateral (select x from u where x = l.k + 1 limit 1) m
--# rows
select t.a, m.* from t, lateral (select l.x, l.g from (select x, generate_series(1, t.a) as g from u where x = t.a) l) m
--# rows
select t.a, l.* from t left join lateral (select u.x, w.z from u left join lateral (select z from u i where i.x = u.x and i.z > t.b limit 1) w on true where u.x = t.a) l on true
--# rows
select t.a, l.x from t left join (u join lateral (select u.x + 1 as p) j on true) l on l.p = t.a
--# rows
select t.a, l.c from t, lateral (select distinct on_.x as c from u on_ where on_.x > t.a) l where t.a > 4
--# rows
select t.a, l.* from t, lateral (select x, count(*) from u where z > t.b group by x having count(*) > 1) l
--# rows
select l.* from t, lateral (select t.*) l where l.a < 3
--# rows
select t.a, l.q from t, lateral (select (select max(z) from u where x = t.a) as q) l
--# rows
select x.a, z.b from t x, lateral (select y.a from t y where y.a = x.a + 1) y, lateral (select b from t w where w.a = y.a and w.a <> x.a) z
--# rows
select a, (with q as (select x, z from u where x = t.a) select count(*) from q i, q j) from t
--# rows
select a, (with recursive n(i) as (select t.a union all select i + 1 from n where i < t.a + (select count(*) from u where x = t.a)) select sum(i) from n) from t
--# rows
with q as (select x, count(*) as n from u group by x) select a, (select n from q where q.x = t.a), a in (select x from q where n > 1) from t
--# rows
select a, (select l.v from s, lateral (select s.v || t.c as v) l where s.k = t.a) from t
--# rows
select a, (select count(*) from t i where i.a > t.a and not exists (select 1 from u where x = i.a)) from t
--# rows
select k, (select max(e) from unnest(r.a) e), array(select e * 2 from unnest(r.a) e where e is not null) from r
--# rows
select k, 2 = any (select unnest(a)) from r
--# rows
select a, (select x from u where x = t.a and z = 30 group by x) from t
--# rows
select a, (select 1 / (t.a - 11 - (select count(*) from u where x = 99))) from t
--# rows
select a, case when a > 0 then 1 else (select 1 / 0 from u where x = t.a) end from t
--# rows
select (select x from u where x = t.a) from t where a = 2
--# rows
select 1 from t, lateral (select x from u where z = (select y.z from u y where y.x = t.a)) l where t.a = 2
--# rows after=t
update t set b = (select max(z) from u where x = t.a) returning a, b
--# rows after=t
update t set b = b + 1, c = (select y from u where x = t.a order by y limit 1) where exists (select 1 from u where x = t.a) or a = 9 returning a, b, c, (select count(*) from u where z = t.b)
--# rows after=t
delete from t where (select count(*) from u where x = t.a) > 1 or b in (select z from u where x = t.a) returning a, exists (select 1 from u where x = t.a)
--# rows after=t
insert into t (a, b) select x + 100, (select max(b) from t where t.a = u.x) from u where y is not null and x not in (2, 6) returning a, b, (select max(a) from t i where i.a < t.a)
--# rows after=u
insert into u select t.a, l.y, 7 from t left join lateral (select y from u where x = t.a limit 1) l on true where t.a in (3, 4, 11)
--# rows
with recursive r(n) as (select 1 union all select l.n from (values (1)) v(x), lateral (select a.n + v.x as n from (select distinct n from r) a where a.n < 5 offset 0) l) select n from r
--# rows
with recursive r(n) as (select 1 union select l.n from (values (1), (2)) v(x), lateral (select i.x + 1 as n from u i, r where i.x = r.n and i.x + v.x > 0 offset 0) l) select n from r
--# rows
with recursive r(n) as (select 1 union all select (select max(n) from r) + 1 from t where a = 2 and (select count(*) from r i where i.n > t.a) < 1) select n from r
--# rows
with recursive r(n) as (select 4 union select l.n from (values (1), (2)) s(d), lateral (select r.n + s.d as n from r where r.n < 6 offset 0) l) select n from r
--# rows
with recursive r(n) as (select 0 union all select l.n from (values (1), (2)) s(d), lateral (with q as materialized (select n from r) select max(q.n) + s.d as n from q, generate_series(1, 2) having max(q.n) < 4) l) select n from r
--# rows
select t.a, l.v, l.w, l.y from t left join lateral (select t.b + u.x as v, t.a as w, u.y, coalesce(t.c, 'none') || 'x' as z from u) l on t.a = length(l.y) or l.w = 2
--# rows
select t.a, l.v, l.w from t left join lateral (select t.a + u.x as v, t.a as w, u.x as k from u where u.z > t.a) l on t.a = l.k
--# rows
select t.a, l.v, l.w from t left join lateral (select t.a + u.x as v, t.a as w, u.x as k from u) l on t.a = l.k and l.v < 5
--# rows
select t.a, l.v from t left join lateral (select 1 / (t.a - 1) as v, u.x as k from u) l on t.a = l.k
--# rows
select t.a, l.v is null, l.w from t left join lateral (select t.b as v, 7 as w, u.x as k from u) l on t.a = l.k where l.v is null
--# rows
select t.a, i.a from t join t i on t.b = i.b where exists (select 1 from u where u.x = i.a and not exists (select 1 from s where s.k = t.a))
--# rows
select a from t where exists (select 1 from u where u.x = t.a and t.b > 0 and t.a in (select k from s))
--# rows
select a from t where a in (select x from u where t.b is not null and exists (select 1 from s where k = t.a or k = u.x))
--# rows
select t.a, (select sum(w) from (select sum(u.x) over (order by u.x, u.y) + t.a as w from u) q) from t
--# rows
select t.a, (select string_agg(q.r::text, ',' order by q.x, q.r) from (select u.x, rank() over (partition by u.x > t.a order by u.x + t.b) as r from u) q) from t
--# rows
select t.a, l.x, l.n from t, lateral (select u.x, row_number() over (order by u.x, u.y, t.a) as n from u where u.x >= t.a) l
--# rows
select t.a, l.x, l.n from t left join lateral (select u.x, count(*) over () as n from u where u.x = t.a) l on true
--# rows
select a from t where exists (select 1 from (select u.x, row_number() over (order by u.x, u.y) as n from u) q where q.x = t.a and q.n < 3)
--# rows
select a from t where a not in (select row_number() over (order by u.x) from u where u.y is not null)
--# rows
select a from t where a in (select lag(u.x) over (order by u.x, u.y) from u)
--# rows
select a from t where a not in (select lag(u.x) over (order by u.x, u.y) from u)
--# rows
select a, row_number() over (order by (select max(x) from u where u.x <= t.a), a, b) from t
--# rows
select a, sum((select count(*) from u where u.x = t.a)) over (partition by exists (select 1 from s where s.k = t.a) order by a, b) from t
--# rows
select t.a, l.v from t, lateral (select max(t.a) over (order by u.x rows between 1 preceding and current row) + u.x as v from u offset 0) l
--# rows
select t.a, (select first_value(u.x + t.a) over (order by u.x desc nulls last, u.y) from u limit 1) from t
--# rows after=t
insert into t (a, b) values (1, 5), (11, 6) on conflict do nothing
--# rows after=t
insert into t (a, b) values (1, 5), (11, 6), (11, 7) on conflict (a) do nothing returning a, b
--# rows after=t
insert into t (a, b) values (1, 5), (11, 6) on conflict (a) do update set b = excluded.b returning a, b, c
--# rows after=t
insert into t (a, b, c) values (1, 5, 'x'), (2, 6, 'y'), (12, 7, 'z') on conflict on constraint t_pkey do update set b = t.b + excluded.b, c = excluded.c || t.c returning *
--# rows after=t
insert into t (a, b) values (1, 5), (2, 6), (3, null) on conflict (a) do update set b = excluded.b where t.b < 20 returning a, b
--# rows after=t
insert into t as q (a, b) values (4, 5), (5, 6) on conflict (a) do update set (b, c) = (excluded.b, q.c || 'n') where q.b is null or excluded.b > 5 returning q.*
--# rows after=t
insert into t (a) select x from u where x is not null on conflict (a) do nothing returning a
--# rows after=t
insert into t (a, b, c) select distinct on (x) x, z, y from u where x is not null order by x, y on conflict (a) do update set b = coalesce(excluded.b, 0) + coalesce(t.b, 0), c = excluded.c returning a, b, c
--# rows after=t
insert into t (a, b) values (2, 1), (3, 1) on conflict (a) do update set b = (select max(z) from u) + excluded.b returning a, b
--# rows after=t
insert into t (a, b) values (2, 1), (3, 1) on conflict (a) do update set b = 9 where exists (select from u where u.x = excluded.a and u.y = 'two') returning a, b
--# rows after=t
insert into t (a, b) values (2, 1), (3, 1), (6, 1) on conflict (a) do update set b = 9 where t.a in (select x from u where z > 25) returning a, b
--# rows after=t
insert into t (a, b) values (2, 1), (13, 1) on conflict (a) do update set c = default, g = '2020-02-02' returning a, b, c, g
--# rows after=t
insert into t (a, b, h) values (2, 1, 7), (13, 1, 8) on conflict (a) do update set h = excluded.h * t.b, f = excluded.f is null
--# rows after=t
with n(k, v) as (values (1, 100), (20, 200)) insert into t (a, b) select k, v from n on conflict (a) do update set b = excluded.b + (select sum(v) from n)::int returning a, b
--# rows after=t
with n as (select max(z) as z from u) insert into t (a, b) values (3, 1), (30, 1) on conflict (a) do update set b = (select z from n) where excluded.b < (select z from n) returning a, b, (select z from n)
--# rows after=t
insert into t (a, b) values (2, 1) on conflict (a) do update set b = 2 where false returning a, b
--# rows after=t
insert into t (a, b) values (2, 1) on conflict (a) do update set b = 2 where null
--# rows after=s
insert into s values (1, 'q', null) on conflict do nothing returning k, v
--# rows after=t
insert into t (a, b) values (4, 1) on conflict (a, a) where b > 3 do update set b = excluded.a + t.a + excluded.b returning b
--# rows after=t
insert into t (a, b) values (2, 1), (3, 2) on conflict (a) do update set a = t.a + 100, b = excluded.b returning a, b
--# rows after=t
insert into t (a, b) values (3, 1) on conflict (a) do update set b = 1 / (t.b - 10)
--# rows after=t
insert into t (a, b) values (2, 1), (2, 2) on conflict (a) do update set b = excluded.b
--# rows after=t
insert into t (a, b) values (21, 1), (21, 2) on conflict (a) do update set b = excluded.b
--# rows after=t
insert into t (a, b) values (2, 1), (2, 2) on conflict (a) do update set b = excluded.b where excluded.b = 2 returning a, b
--# rows after=t
insert into t (a, b) values (2, 1), (null, 2) on conflict (a) do update set b = excluded.b
--# rows after=t
insert into t (a, b) values (2, 1) on conflict (a) do update set a = null
--# rows after=t
insert into t (a, b) values (2, 1) on conflict (a) do update set a = 1
--# rows after=t
insert into t (a, b) values (2, 1) on conflict (b) do nothing
--# rows after=t
insert into t (a, b) values (2, 1) on conflict (a, b) do nothing
--# rows after=t
insert into t (a, b) values (2, 1) on conflict ((a + 1)) do nothing
--# rows after=s
insert into s values (1, 'q', null) on conflict (k) do nothing
--# rows
select distinct on (b) b, a, c from t order by b, a
--# rows
select distinct on (b) b, a from t order by b desc nulls last, a desc
--# rows
select distinct on (f) f, count(*) as n from t group by f, b order by f nulls first, 2 desc
--# rows
select distinct on (x, z) y from u order by z, x, y desc
--# rows
select distinct on (c) c from t
--# rows
select distinct on (d) d, a from t order by d, a limit 3 offset 1
--# rows
select distinct on (e, e) e, a from t order by 1, a desc
--# rows
select distinct on (b, c) b, c, a from t order by b, c, a
--# rows
select distinct on (b, c) b, c from t order by c
--# rows
select distinct on (b % 20) a, b from t order by b % 20, a desc
--# rows
select distinct on (1) a from t order by a
--# rows
select distinct on (b) a, b from t order by b, a, c desc
--# rows
select * from (select distinct on (b) b, a, c from t order by b, a) q where b = 20
--# rows
select * from (select distinct on (b) b, a, c from t order by b, a) q where a > 1
--# rows
select * from (select distinct on (b) b, a, c from t order by b, a) q where b > 10 and c like 'b%'
--# rows
select t.a, l.* from t left join lateral (select distinct on (u.x) u.x, u.y from u where u.x >= t.a order by u.x, u.y desc) l on true where t.a < 7 order by t.a, l.x
--# rows
select a, (select count(*) from (select distinct on (i.b) i.b from t i where i.a <= t.a) q) from t
--# rows
select a from t where exists (select distinct on (x) x from u where x = t.a)
--# rows
select a from t where a in (select distinct on (z) x from u order by z, x)
--# rows
select distinct on (b) b, generate_series(1, 2) as g from t where b > 10 order by b
--# rows
select distinct on (b) b, generate_series(1, 2) as g from t where b > 10 order by b, g desc
--# rows
select distinct on (g) generate_series(1, 3) as g, 7 from t
--# rows
select distinct on (b) b, a from t where b = 20 order by b, a desc
--# rows
select distinct on (upper(c)) upper(c), c, a from t order by upper(c), c collate "C", a
--# rows
select distinct on (iv) k, iv from m order by iv, k
--# rows
select distinct on (b) b from t union all select distinct on (x) x from u
--# rows
with recursive r(n) as (select 1 union all select l.n from (select distinct on (n % 2) n + 1 as n from r) l where l.n < 6) select n from r
--# rows
select count(*), sum(a) from (select distinct on (b) a from t order by b, a) q
--# rows after=u
insert into u (x, y) select distinct on (f) a, 'first' from t order by f, a
--# rows
select distinct on (b) null, 'x' from t
--# rows
select distinct on ('x'::text) 'x', a from t order by 'x'::text, a
--# rows
select distinct on (b) b, a from t where b = 20 order by b, c desc, a
--# rows
select distinct on (b, c) b, c, a from t where b = 20 order by b, c, a desc
--# rows
select distinct on (b, c) b, c, a from t where b = 20 and 'banana' = c order by b, c, a desc
--# rows
select t.a, l.* from t, lateral (select distinct on (x) x, y from u where x = t.a order by x, y) l order by t.a
--# rows
select distinct on (b) b, a from t where b = a * 10 order by b, a
--# rows
select distinct on (b) b, a from t where b = 20 or a = 1 order by b, a
--# rows
select distinct on (t.b) t.b, u.y from t left join u on u.x = t.a and u.x = 2 where t.b = 20 order by t.b, u.y nulls last
--# rows
select distinct on (u.x) u.x, t.a from t left join u on u.x = 2 order by u.x, t.a
--# rows
select distinct on (u.x) u.x, t.a from t left join u on u.x = 2 and t.a > 3 order by u.x, t.a
--# rows
select distinct on (t.b) t.b, u.x from u right join t on t.a = 2 and t.b = 20 order by t.b, u.x
--# rows
select distinct on (b) b, a from t where b = (select max(z) from u where z < 25) order by b, a
--# rows
select distinct on (q.k) q.k, q.a from (select 7 as k, a from t) q order by q.k, q.a desc
--# rows
select distinct on (x) x, y from u where x = 77
--# rows
select a, b from t order by b using >, a using <
--# rows
select b, a from t order by b using > nulls last, a using operator(pg_catalog.>)
--# rows
select array_agg(a order by b using >, a) from t
--# rows
select * from (select distinct on (b) b, 1 / 0 as z from t) q where false
--# rows
select count(*) from (select distinct on (b) b, generate_series(1, 2) from t) q
--# rows
select distinct on (b) b, count(*) from t where b = 20 group by b
--# rows
select distinct on (b) b, count(*) from t where b in (10, 20) group by b, a > 5 order by b, 2 desc
--# rows
select distinct on (b) b, a, row_number() over (order by a) from t order by b, a
--# rows
select distinct on (r) rank() over (order by b nulls last) as r, b from t order by r
--# rows
select distinct on (b) b, sum(a) over (partition by b order by a) as s from t order by b, s desc
--# rows
select distinct on (b) b, n from (select b, a, row_number() over (partition by b order by a) as n from t where b = 20) q order by b, a
--# rows
select b, a, count(*) over (order by b nulls first) from (select distinct on (b) b, a from t order by b, a desc) q
--# rows
select distinct on (b) b, x.v from t, lateral (select max(u.x) over (order by u.x) + t.a as v from u) x order by b, x.v desc
--# rows
select q.b, (select distinct on (u.x) row_number() over (order by u.x, u.y) from u where u.x > q.b::bigint - 20 order by u.x, u.y limit 1) from (select distinct on (b) b from t) q
--# rows
select a, b from t for update
--# rows
select a from t where b = 20 for share
--# rows ordered
select a, b from t order by b nulls first, a desc limit 3 for update
--# rows ordered
select a from t order by a offset 2 limit 3 for no key update
--# rows ordered
select a from t order by b nulls last, a limit 0 for update
--# rows ordered
select b from t where a > 2 order by a limit 4 for key share
--# rows ordered
select b + 1 from t where a > 2 order by c desc nulls last, a limit 4 for update
--# rows
select 1 from t for update
--# rows
select 1 for update
--# rows
select from t where a < 4 for update
--# rows
select t.a, u.y from t join u on t.a = u.x for update
--# rows
select t.a, u.y from t join u on t.a = u.x for update of t
--# rows
select t.a, u.y from t join u on t.a = u.x for update of u
--# rows
select t.a, u.y from t left join u on t.a = u.x for update of t
--# rows
select t.a, u.y from t right join u on t.a = u.x for share of u
--# rows
select u.y from t, u where t.b = u.z for share of t for update of u
--# rows
select a.a, b.a from t a join t b on a.b = b.b and a.a < b.a for update
--# rows ordered
select t.a, x.g from t, generate_series(1, 2) as x(g) order by 1, 2 limit 5 for update of t
--# rows
select x.a, x.c from (select a, c from t where b = 20) x for update
--# rows ordered
select x.a from (select a, c from t order by b, a limit 4) x order by a for update
--# rows
select x.a, y from (select t.a, u.y from t join u on t.a = u.x) x for update of x
--# rows
select a from t where a in (select x from u for update)
--# rows
select a from t where a in (select x from u) for update
--# rows
select a from t where not exists (select 1 from u where x = a) for update
--# rows
select a from t where b > (select avg(b) from t where b < 100) for update
--# rows
select a, (select max(x) from u) from t where a < 3 for update
--# rows
select a, (select x from u order by x limit 1 for update) from t where a < 3
--# rows
select count(*), sum(a) from (select a from t for update) x
--# rows
select distinct b from (select b from t for update) x
--# rows ordered
select a from (select a from t order by a desc limit 3 for update) x order by a
--# rows
with x as (select a, b from t where a < 5 for update) select * from x
--# rows
with x as (select a, b from t where a < 5 for update) select x.a, y.b from x join x y on x.a = y.a
--# rows
with x as (select a from t for update) select 1
--# rows
with x as (select a from t where a > 7) select t.a from t, x where t.a = x.a for update of t
--# rows
select a from t where a in (select x from u union select 9) for update
--# rows
select k, v from s where v = 'a' for update
--# rows
select k, w from s for share
--# rows
select k, a, b from r where k < 5 for update
--# rows ordered
select k from m order by z nulls first, k for update
--# rows
select a from t where false for update
--# rows
select a from t where a = 4 for update
--# rows
select a from t where a = 40 for update
--# rows
select a, c from t where b = 20 and c > 'b' for update
--# rows
select a from t where b in (10, 30) for update
--# rows
select t.a from t, u, s where t.a = u.x and u.x = s.k for update
--# rows ordered
select a, b * 2 as d from t order by d nulls first, a limit 2 for update
--# rows ordered
select a from t order by a limit null for update
--# rows
select x.a from (select a from t for share) x where x.a > 5 for update
--# rows
select a from t where exists (select 1 from (select x from u for update) y where y.x = t.a)
--# rows
select a from t where a in (select y.x from (select x, z from u order by x limit 3 for update) y where y.z = t.b)
--# rows
select t.a from (t left join u on u.x = t.a) join s on s.k = u.x for update
--# rows
select t.a, s.k from (t left join u on u.x = t.a) join s on s.k = t.a
--# rows
select t.a, s.k from (t full join u on u.x = t.b) join s on s.k = u.x
--# rows
select t.a, u.y, s.k from s join (t left join u on u.x = t.a) on s.k = t.a and u.z > 5
--# rows
select * from (select t.a, u.x from t left join u on u.x = t.a for update of u) x where x.x = 2
--# rows
select t.a from t join u on u.x = t.a where not exists (select 1 from s where s.k = t.a and s.v = u.y) for update
--# rows
select t.a, u.y from t join u on u.x = t.a where t.a + u.x in (select k + 1 from s) for update
--# rows
select t.a, u.y from t join u on u.x = t.a where t.a + u.x in (select k + 1 from s)
--# rows
select i, sum(x) over w, avg(x) over w, stddev(x) over w, sum(x) over v, avg(x) over v from (values (1, 1.5::real), (2, 2.25), (3, null), (4, 0.1), (5, 1e10)) t(i, x) window w as (order by i), v as (order by i rows between 1 preceding and 1 following)
--# rows
select i, sum(x) over w, avg(x) over w, min(x) over w, max(x) over w from (values (1, 1.5::real), (2, 2.25), (3, null), (4, 0.1)) t(i, x) window w as (order by i rows between unbounded preceding and unbounded following exclude current row)
--# rows
select p, i, avg(f) over w, sum(f) over w, var_pop(f) over w, avg(f) over v from (values (1, 1, 1.5::float8), (1, 2, 4), (2, 3, 7), (2, 4, null), (2, 5, -1), (3, 6, null)) t(p, i, f) window w as (partition by p order by i), v as (partition by p order by i rows 1 preceding)
--# rows
select i, regr_count(y, x) over w, regr_sxy(y, x) over w, corr(y, x) over w, regr_avgx(y, x) over w from (values (1, 1::float8, 2::float8), (2, null, 5), (3, 4, 7), (4, 2, null), (5, -3, 1)) t(i, x, y) window w as (order by i)
--# rows
select i, min(u) over w, max(u) over w from (values (1, '00000000-0000-0000-0000-000000000005'::uuid), (2, '00000000-0000-0000-0000-000000000003'), (3, null), (4, 'ffffffff-0000-0000-0000-000000000000')) t(i, u) window w as (order by i)
--# rows
select i, min(u) over w, max(u) over w, min(x) over w, max(x) over w from (values (1, '3 days'::interval, 1.5::float8), (2, '1 mon', 'nan'), (3, null, null), (4, '71 hours', '-infinity')) t(i, u, x) window w as (order by i)
--# rows
select i, min(u) over w, max(u) over w, min(n) over w, max(n) over w, min(c) over w, max(c) over w from (values (1, '2024-01-01 00:00+00'::timestamptz, 1.50, 'b'), (2, '2023-01-01 00:00+00', 1.5, 'abc'), (3, null, null, null), (4, 'infinity', -7, 'zz')) t(i, u, n, c) window w as (order by i)
--# rows
select i, bit_and(x) over w, bit_or(x) over w, bit_xor(x) over w, bool_and(x > 2) over w, bool_or(x > 6) over w from (values (1, 7), (2, 3), (3, null), (4, 1), (5, 12)) t(i, x) window w as (order by i)
--# rows
select i, sum(x) over w, avg(x) over w from (values (1, 1::smallint), (2, 3), (3, null), (4, 32767), (5, 12)) t(i, x) window w as (order by i rows between 2 preceding and 1 preceding)
--# rows
select i, stddev(x) over w, variance(x) over w, var_pop(x) over w from (values (1, 1::smallint), (2, 3), (3, null), (4, 32767), (5, 12), (6, 5)) t(i, x) window w as (order by i rows 1 preceding)
--# rows
select i, array_agg(a) over (order by i rows 1 preceding) from (values (1, array[1]), (2, array[2]), (3, array[3, 4])) t(i, a)
--# rows
select i, array_agg(a) over (order by i rows between 1 preceding and current row exclude group) from (values (1, array[1]), (2, array[2]), (3, array[3, 4])) t(i, a)
--# rows
select i, array_agg(a) over (order by i rows between 2 preceding and current row exclude current row) from (values (1, array[1]), (2, array[2]), (3, array[3]), (4, array[3, 4]), (5, array[6])) t(i, a)
--# rows
select i, sum(10 / x) filter (where x < 5) over (order by i) from (values (1, 1), (2, 9), (3, 2), (4, 0), (5, 1)) t(i, x)
--# rows
select i, array_agg(a) over (order by i rows 1 preceding), nth_value(i, case i when 3 then 0 else 1 end) over (order by i rows 1 preceding) from (values (1, array[1]), (2, array[2]), (3, array[3, 4])) t(i, a)
--# rows
select i, nth_value(i, case i when 3 then 0 else 1 end) over (order by i rows 1 preceding), array_agg(a) over (order by i rows 1 preceding) from (values (1, array[1]), (2, array[2]), (3, array[3, 4])) t(i, a)
--# rows
select i, array_agg(a) over (order by i rows 1 preceding), nth_value(i, case i when 4 then 0 else 1 end) over (order by i rows 1 preceding) from (values (1, array[1]), (2, array[2]), (3, array[3, 4]), (4, array[5, 6])) t(i, a)
--# rows
select i, array_agg(a) over (order by i rows 1 preceding), nth_value(i, case i when 2 then 0 else 1 end) over (order by i rows 1 preceding) from (values (1, array[1]), (2, array[2]), (3, array[3, 4]), (4, array[5, 6])) t(i, a)
--# rows
select i, array_agg(a) over (order by i rows 1 preceding), sum(b) over (order by i) from (values (1, array[1], 9223372036854775807::money), (2, array[2], 0), (3, array[3, 4], 1)) t(i, a, b)
--# rows ordered
with recursive r(n) as (select 1 union all select n + x + length('a') from r cross join (values (1), (2)) v(x) where n < 4) select n from r order by n
--# rows ordered
select a from t where a not in (select row_number() over (order by x) from u) order by a
--# rows ordered
select a from t where a not in (select count(*) over (order by x) from u) order by a
--# rows ordered
select a from t where a not in (select rank() over (order by x) from u) order by a
--# rows ordered
select a from t where a not in (select lag(x) over (order by x) from u) order by a
--# rows ordered
select a from t where a not in (select sum(x) over (order by x) from u) order by a
--# rows
with w as materialized (select a from t where a < 4) select (select max(a) from w) + (select min(x) from u), (select min(x) from u) + (select count(*) from w)
--# rows ordered
with w as not materialized (select i, (select max(x) from u where x < 3) m from generate_series(1, 3) i) select l.i, l.m, r.m from w l join w r on l.i = r.i order by 1
--# rows
select i, sum(x) over (order by i), count(*) over (partition by s || 'a\"l') from (values (1, 2, 'x'), (2, 3, 'y'), (3, 4, 'x')) t(i, x, s) order by count(*) over (partition by s || 'a\"l'), i
--# rows ordered
select i, sum(i) over (order by s || 'location: 7', i), sum(i) over (order by s || 'location: 8', i) from (values (1, 'x'), (2, 'y'), (3, 'x')) t(i, s) order by i
--# rows
select k, count(*) over (order by h range between '0' preceding and '0' following), count(*) over (order by ht range between '0' preceding and '0' following) from m
--# rows
select k, count(*) over (order by iv range between '0' preceding and '0' following), count(*) over (order by z range between '0' preceding and '0' following) from m
--# rows
select v, count(*) over (order by v range between 'infinity' preceding and 'infinity' preceding), count(*) over (order by v range between 'infinity' following and 'infinity' following) from (values ('infinity'::interval), ('-infinity'), ('1 day'), ('2 days')) t(v)
--# rows
select v, count(*) over (order by v range between 'infinity' preceding and 'infinity' preceding), count(*) over (order by v desc range between 'infinity' following and 'infinity' following) from (values ('infinity'::float8), ('-infinity'), (1), (2), ('nan')) t(v)
--# rows
select v, count(*) over (order by v range between 'infinity' preceding and 'infinity' preceding), count(*) over (order by v desc range between 'infinity' following and 'infinity' following) from (values ('infinity'::numeric), ('-infinity'), (1), (2), ('nan')) t(v)
--# rows
select count(*) over (order by v range between '-1' preceding and current row) from (values (1::float8), (2)) t(v)
--# rows
select count(*) over (order by v range between 'nan' preceding and current row) from (values (1::float8), (2)) t(v)
--# rows
select count(*) over (order by v range between 'nan' preceding and current row) from (values (1::numeric), (2)) t(v)
--# rows
select count(*) over (order by v range between -1.5 preceding and current row) from (values (1::numeric), (2)) t(v)
--# rows
select x, max(v) over (order by x rows 1 preceding), min(v) over (order by x), max(v) over (order by x rows between 1 preceding and 1 following exclude current row) from (values (1, '10:00+02'::timetz), (2, '09:00+00'), (3, '08:00-03'), (4, null), (5, '01:00+00')) t(x, v)
--# rows
with recursive r(n) as (select 1 union all select n + v + length('a') from r, (values (1), (2)) t(v) where n < 5) select n, count(*) from r group by n
--# rows
with recursive r(n) as (select 1 union all select n + x + length('a') from r, unnest(array[1, 3]) x where n < 6) select n, count(*) from r group by n
--# rows
with recursive r(n) as (select 1 union all select n + x + length('a') from r, generate_series(1, n) x where n < 5) select n, count(*) from r group by n
--# rows
with recursive r(n, k) as (select 1, 1::int8 union all select n + length('a'), row_number() over (order by v desc) from r, (values (1), (2), (3)) t(v) where n < 3) select n, k, count(*) from r group by n, k
--# rows
with w as materialized (select x from generate_series(1, 5) x) select x, lag(x, (select min(x) from w)) over (order by x), (select count(*) from w) from w
--# rows
with w as materialized (select x from generate_series(1, 5) x) select x, sum(x) over (order by x rows between (select min(x) from w) preceding and (select min(x) + 1 from w) following) from w
--# rows
with w as materialized (select x from generate_series(1, 5) x) select x, sum(x * (select max(x) from w)) filter (where x > (select min(x) from w)) over (order by x), nth_value(x, (select min(x) + 1 from w)) over (order by x) from w
--# rows ordered
select i, var_samp(x) over (order by i rows between 1 preceding and current row), stddev(x) over (order by i rows between 1 preceding and current row) from (values (1, 1.0000000001), (2, 1.0000000002), (3, 2), (4, 3), (5, 5)) v(i, x) order by i
select n[0], n[2], n[3], n[63], n[64], n[-1], n[null], pg_typeof(n[0])::oid from (values ('abc'::name), (null), ('')) v(n)
--# rows
select ('abc'::name)[a] from t
--# rows
select ('abc'::name)[0][1], ('abc'::name)['1']
--# rows
select pg_typeof(a)::oid, pg_typeof(b + 1)::oid, pg_typeof(c)::oid, pg_typeof(d)::oid, pg_typeof(array[a])::oid, pg_typeof(c || 'x')::oid, pg_typeof(a > 1)::oid from t
--# rows
select pg_typeof('a')::oid, pg_typeof(null)::oid, pg_typeof(1.0::numeric(3, 1))::oid, pg_typeof('a'::varchar(3))::oid, pg_typeof(1)::oid, pg_typeof(1) = 23::oid
--# rows
select pg_typeof(1 / a)::oid from t where a = 1
--# rows
select pg_typeof(1 / (a - a)) from t
--# rows
select u from u order by x, y, z
--# rows
select u.x, (u).y, (u.*).z from u order by x, y, z
--# rows
select u from u order by u
--# rows
select u from u order by u desc
--# rows
select distinct z, row(z, 1) from u order by 2
--# rows
select u is null, u is not null, row(x, y) is null, row(x, y) is not null from u order by u
--# rows
select row(null, null) is null, row(null, 1) is not null, row() is null, row(row(null)) is null
--# rows
select t.a, u from t left join u on x = a order by a, u
--# rows
select t.a, (u).y, u is null from t left join u on x = a order by a, u
--# rows
select t.a, row_to_json(u) from t left join u on x = a and z > 1 order by a, u
--# rows
select t.a, count(u), count(distinct u), json_agg(u order by u) from t left join u on x = a group by a order by a
--# rows
select a, s from t left join (select x, 1 one from u where z is not null) s on s.x = a order by a, s
--# rows
select row_to_json(s) from (select a, b, c "C d", d, f, g from t) s order by s.a
--# rows
select to_jsonb(s), s from (select a, array[row(a, b)] r from t) s order by a
--# rows
select (s.r).a from (select t r from t) s where (s.r).a = 2
--# rows
select (s.r).b, count(*) from (select t r from t) s where (s.r).a > 1 group by 1 order by 1
--# rows
select a from t where (a, b) > (2, 20) order by a
--# rows
select a from t where (a, b) >= (2, 20) order by a
--# rows
select a from t where (a, b) < (3, 10) order by a
--# rows
select a from t where (a, b) <= (3, 10) order by a
--# rows
select a from t where (b, a) > (10, 1) order by b, a
--# rows
select a from t where (b, a) < (20, 6) order by b desc, a desc limit 3
--# rows
select a from t where (a, b) = (2, 20)
--# rows
select a from t where (a, b) <> (2, 20) order by a
--# rows
select a from t where (a, b) is distinct from (4, null) order by a
--# rows
select a from t where (a, b) in ((1, 10), (4, null), (5, 30)) order by a
--# rows
select a from t where (a, b) not in ((1, 10), (5, 31)) order by a
--# rows
select (null, 1) < (2, 3), (1, null) < (2, 3), (1, null) < (1, 3), (2, null) < (1, 3), (1, 2, null) >= (1, 3, 4)
--# rows
select (1, 'a') = (1, 'a'), row(1, 'a') < row(1, 'b'), row(1) = row(1)
--# rows
select u = u from u order by u
--# rows
select x from u where u = (select u from u where x = 1 order by u limit 1)
--# rows
select a, lag(s) over (order by a), first_value(s) over (order by a desc) from (select a, b from t) s order by a
--# rows
select u, count(*) from (select * from u union all select * from u) u group by u order by u
--# rows
select u from u union select u from u order by 1
--# rows
select u from u intersect select u from u where x > 1 order by 1
--# rows
select (select row(max(a), 1) from t where a = x) from u order by u
--# rows
select (select s from (select a, b from t where a = x) s) from u order by u
--# rows
select array_agg(s order by a) from (select a, b from t) s
--# rows
select (array_agg(s order by a))[2] from (select a, b from t) s
--# rows
select ((array_agg(u order by u))[2]).y from u
--# rows
select v.* from u, lateral (values (u.*, 1), (3, 'c', 4, 5)) v order by 1, 2, 3, 4
--# rows
select row(1, 'a b', 'q"r\s', null, '', true, 1.50, array[1, 2], row(1, 2))::text
--# rows
select row(1, 'z', 3)::u, (row(1, 'z', 3)::u).y, row(1, 2, '4')::u
--# rows
with r as (select 1 a, 'k' b) select r, row_to_json(r), (r).b from r
--# rows
select x, row_to_json(x) from json_to_recordset('[{"a": 1}, {"a": 2}]') as x(a int, b text)
--# rows
select jsonb_each('{"a": 1, "b": [2]}'), 7
--# rows
select (jsonb_each('{"a": 1, "b": [2]}')).*
--# rows
select u::text || '!', concat(u, 1), length(u::text) from u order by u
--# rows
select max(a), count(row(a, b)), count(s) from (select a, b from t) s
--# rows
select a from t where row(a, b) between row(1, 11) and row(3, 5) order by a
--# rows
select a, b, x, y from t join u on a = x where a = 1 order by a, x, y
--# rows
select a, b, x, y from t left join u on a = x where a = 1 order by a, x, y
--# rows
select a, b, x, y from t left join u on a = x and x = 2 order by a, x, y
--# rows
select a, b, x, y from u right join t on a = x where a = 2 order by a, x, y
--# rows
select t.a, s.a, x from t left join (select a from t where a = 2) s on s.a = t.a left join u on x = s.a order by 1, 2, 3
--# rows
select t.a, r.a, x from t join t r on r.a = t.a join u on x = r.a where x = 1 order by 1, 2, 3
--# rows
select a from t where a = 1 and not exists (select 1 from u where x = a) order by a
--# rows
select a from t where a = 5 and a not in (select x from u) order by a
--# rows
select a from t where exists (select 1 from u where x = a and x = 2) order by a
--# rows
select v.a, x from (select a from t where a = 1 union all select x from u where x = 1) v join u on x = v.a order by 1, 2
--# rows
select v.a, x from (select a::int8 from t) v join u on x = v.a where v.a = 1 order by 1, 2
--# rows
select t.a, u.y from t join u on u.y = 'c' and u.x = t.a and t.a = length('ab') order by 1, 2
--# rows
select s.a, n, x from (select a, count(*) n from t group by a) s left join u on x = a where a = 2 order by 1, 2, 3
--# rows
select t.a, t.b, n from t join (select 1 as n, 1 as m from u) r on t.a = n and t.b = n and t.b = m where t.a = 1 order by 1, 2, 3
--# rows
select t.a, t.b, n, y from t join (select 1 as n, 1 as m, y from u union all select 2, 2, y from u) r on t.a = n and t.a = m where t.a = 1 order by 1, 2, 3, 4
--# rows
select t.a, r.w from t left join (select 1 as w, t.a from t left join (select 2 as w, x from u) q on t.a = q.w where t.a = 1) r on t.a = r.w where t.a = 1 order by 1, 2
--# rows
select a, y from t full join u on a = x and b > 10
--# rows
select a, x, y from t full join u on a = x and z = b
--# rows
select a, x from t full join u on a = x and a > z
--# rows
select a, x from t full join u on x = a + 1 where a is null or x is null
--# rows
select a, x from t full join u on a = x where coalesce(a, x) > 5
--# rows
select a, x from t full join u on a = x where a > 5 or x > 5
--# rows
select a, x from t full join u on a = x where a is null
--# rows
select a, x from t full join u on true where a < 3
--# rows
select a, x from t full join u on false
--# rows
select a, x from t full join u on null
--# rows
select a, x from t full join (select * from u where false) v on true
--# rows
select a, x from (select * from t where false) t full join u on true
--# rows
select a, x from (select * from t where false) t full join u on a = x
--# rows
select a, x from t full join (select * from u where false) v on a = x
--# rows
select a, x from t full join u on a < x
--# rows
select a, x from t full join u on a = 1
--# rows
select a, x from t full join u on a = 1 or a = x
--# rows
select a, x from t full join u on a = x or b = z
--# rows
select a, k from t full join s on a = k
--# rows
select h, k from t full join s on h = k
--# rows
select c, y from t full join u on c = y
--# rows
select t.g, m.g, z from t full join m on t.g = m.g
--# rows
select t.g, m.z from t full join m on t.g = m.z
--# rows
select a, x, k from t full join u on a = x full join s on k = coalesce(a, x)
--# rows
select a, x, k from t full join u on a = x left join s on k = x
--# rows
select a, x, k from s left join (t full join u on a = x) on k = a
--# rows
select a, x, k from t full join u on a = x join s on k = x
--# rows
select a, x, k from (t full join u on a = x) right join s on k = a
--# rows
select a from t where exists (select 1 from u full join s on x = k where x = a)
--# rows
select a, (select count(*) from u full join s on x = k where x = a or k = a) from t
--# rows
select count(*), count(a), count(x) from t full join u on a = x
--# rows
select b, count(*), count(z) from t full join u on b = z group by b
--# rows
select t.a, r.w from t full join (select 1 as w) r on t.a = r.w
--# rows
select t.a, r.w from t full join (select 'x' as w, x from u) r on t.a = r.x where r.w is null
--# rows
select * from (select a, b from t) p full join (select x as a, z from u) q using (a)
--# rows
select * from (select a, b from t) p natural full join (select x as a, z as b from u) q
--# rows
select a from (select a, b from t) p full join (select x as a, z from u) q using (a) where a > 5
--# rows
select a, p.a, q.a from (select a, b from t) p full join (select x as a, z from u) q using (a) where a = 11
--# rows
select h, p.h, q.h from (select h from t) p full join (select k as h from s) q using (h)
--# rows
select h from (select k as h from s) q full join (select h from t) p using (h) order by h
--# rows
select j.a, j from (select a, b from t) p full join (select x as a, z from u) q using (a) as j
--# rows
select a, count(*) from (select a, b from t) p full join (select x as a, z from u) q using (a) group by a
--# rows
select a, b, k from (select a, b from t) p full join (select x as a, z from u) q using (a) full join (select k::int as a, k from s) o using (a)
--# rows
select p, q from (select a, b from t) p full join (select x as a, z from u) q using (a)
--# rows
select p is null, q is null from (select a, b from t) p full join (select x as a, z from u) q on p.a = q.a
--# rows
select * from (select a from t) p natural full join (select z from u where x = 1) q
--# rows
with recursive w(n, m) as (select 1, 1 union all select n + 1, x from w full join u on n = x where n < 4) select * from w
--# rows
with recursive w(n) as (select 1 union all select w.n + 1 from (select * from u where x < 4) u full join t on x = a join w on w.n = coalesce(t.a, u.x) where w.n < 6) select * from w
--# rows
select a, x from t full join u on a = x order by a nulls first, x limit 3
--# rows
select a, x from t full join u on a = x limit 0
--# rows
select 10 / (a - 1), x from t full join u on a = x + 10 where a = 1 or x = 1
--# rows
select k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q using (k) group by p.k, q.k
--# rows
select k + 1 from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q using (k) group by q.k, p.k
--# rows
select k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q using (k) group by coalesce(p.k, q.k)
--# rows
select coalesce(p.k, q.k), count(*) from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q using (k) group by k
--# rows
select k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q using (k) group by p.k
--# rows
select p.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q using (k) group by k
--# rows
select k, n from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q using (k, n) group by k, p.n, q.n
--# rows
select count(*) from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q using (k) group by k having k > 2
--# rows
select count(*) from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q using (k) group by p.k, q.k having k > 2 order by k
--# rows
select (select count(*) from s where s.k = r.k) from (select k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q using (k)) r
--# rows
select k, (select count(*) from s where s.k = p.k) from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q using (k) group by k, p.k
--# rows
select (select count(*) from s o where o.k = k) from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q using (k) group by p.k, q.k
--# rows
select k, (select max(v) from s o where o.k = r.k) from (select a as k from t) r full join (select x as k from u) q using (k) group by k, r.k
--# rows
select k, sum(k) over (order by k) from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q using (k) group by p.k, q.k
--# rows
select * from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q using (k) where k = 2
--# rows
select * from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q using (k) where k = 11
--# rows
select * from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q using (k) where 6 = k and n is not null
--# rows
select * from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q using (k, n) where k = 2 and n = 20
--# rows
select p.n, q.n from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on p.k = q.k where coalesce(q.k, p.k) = 11
--# rows
select p.n, q.n from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on p.k = q.k where coalesce(p.k, q.k) = 11
--# rows
select p.n, q.n from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on p.k = q.k + 1 where coalesce(p.k, q.k + 1) = 3
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on p.k = q.k where coalesce(p.k, q.n) = 10
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on not (p.k <> q.k)
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on (p.k = q.k) = true
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on (p.k <> q.k) = false
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on false <> (p.k = q.k)
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on p.k = q.k or false
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on p.k = q.k or p.k = q.k
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on p.k = q.k and true
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on (p.k = q.k and p.n = 10) or (p.k = q.k and q.n = 20)
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on (p.k = q.k and p.n = 10) or p.k = q.k
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on not (p.k <> q.k or p.n < q.n)
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on not (p.k <> q.k and p.n < q.n)
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on not not (p.k = q.k)
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on case when true then p.k = q.k end
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on (p.k = q.k) is not false
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on p.k = q.k and null
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on p.k = q.k and false
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on p.k < q.k where false
--# rows
select p.k, q.k from (select a as k from t where false) p full join (select x as k from u where false) q on p.k < q.k
--# rows
select p.k, q.k from (select a as k from t) p full join (select x as k from u where false) q on p.k < q.k
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on 1 = 1
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on now() > '2000-01-01'
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on (select true)
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on current_user is not null
--# rows
select p.k, q.k from (select a as k, b as n, c from t) p full join (select x as k, z as n, y from u) q on random() < 2
--# rows after=t
merge into t using u on a = x when matched and z > 10 then update set b = z, c = y when not matched then insert (a, b, c) values (x + 100, z, y)
--# rows after=t
merge into t using (select distinct on (x) * from u where x is not null order by x, y) u on a = x when matched and z >= 20 then update set b = t.b + z, c = y when matched then delete when not matched then insert (a, b, c) values (x, z, y) when not matched by source and b is null then delete when not matched by source and b > 1000 then update set b = -1 returning merge_action(), t.*, u.*
--# rows after=t
merge into t using (select distinct on (x) * from u where x is not null order by x, y) u on a = x when not matched then insert values (x, z, y, 1.005, 2, true, '2020-01-01', x * 2) returning *
--# rows after=t
merge into t using (select distinct on (x) * from u where x is not null order by x, y) u on a = x when not matched by source and exists (select from s where k = a) then delete when not matched by source then update set d = 1.239, f = not f returning a, d, f, x
--# rows after=t
merge into t using (values (1, 'one'), (4, 'four'), (44, 'more')) as v (p, q) on a = p and b is not null when matched then update set c = q, a = p + 200 when not matched then insert (c, a) values (q, p + 300) returning merge_action(), a, c, p
--# rows after=t
merge into t using (values (1, 'one'), (4, 'four'), (44, 'more')) as v (p, q) on a = p when matched and c = 'apple' then do nothing when matched and c = 'Apple' then update set c = q when matched then delete when not matched and q = 'none' then insert values (p) returning t.a, v.q, merge_action() || q
--# rows after=t
merge into t using generate_series(1, 3) g on a = g and g < 3 when matched then update set b = (select sum(z) from u where x = a) when not matched then insert (a, b) values (g + 50, (select count(*) from u)) when not matched by source and a > 8 then delete returning merge_action(), a, b, g
--# rows after=t
merge into t using (select max(x) as m from u) u on a = m when matched then delete when not matched then insert (a) values (m) returning a, m
--# rows after=t
merge into t using t o on t.a = o.b / 10 and o.a < 3 when matched then update set b = o.a when not matched by source and t.a > 9 then delete
--# rows after=t
merge into t using (select * from u where false) u on a = x when matched then delete when not matched then insert values (x) when not matched by source and a in (1, 2) then update set b = coalesce(b, 0) + 1 returning a, b, x, y
--# rows after=t
merge into t using (select 1) one on true when matched and a % 2 = 0 then delete when matched and a < 4 then update set b = null when not matched then insert values (1) returning t.a, t.b
--# rows after=t
merge into t using (select 1) one on false when matched then delete when not matched then insert values (77) returning t
--# rows after=t
merge into t using u on a = x when matched then delete
--# rows after=t
merge into t using u on a = x and x = 6 when matched then update set b = 1
--# rows after=t
merge into t using u on a = x when not matched then insert values (x)
--# rows after=t
merge into t using u on a = x when not matched and x = 11 then insert values (1)
--# rows after=t
merge into t using u on a = x when matched and x = 1 then update set b = 1 / (z - 10)
--# rows after=t
merge into t using u on a = x when matched and x = 1 and 1 / (z - 10) = 1 then delete
--# rows after=t
merge into t using u on a = x when matched and x = 1 then update set a = 3
--# rows after=t
merge into t using u on a = x when matched and x = 1 then update set b = z when matched then do nothing returning t.a, u
--# rows after=s
merge into s using t on k = a when matched then update set w = '2000-01-01', v = c when not matched and a < 9 then insert values (a, 'n' || a) when not matched by source then delete returning merge_action(), s, t.a
--# rows after=s
merge into s using t on k = a when not matched then insert (v) values (c)
--# rows after=s
merge into s using t on k = a when not matched and a = 9 then insert values (a, 'far too long a text')
--# rows after=t
with v as (select a, count(*) as n from t join u on x = a group by a) merge into t using v on t.a = v.a when matched and n > 1 then delete when matched then update set h = n returning t.a, t.h, n
--# rows after=t
merge into t using u on a = x and z = 10 and b = 10 when matched then update set c = 'pushed' when not matched by source and b = 20 then update set c = 'left' returning a, c, y
--# rows after=t
merge into t using (s join u on k = x) on a = k when matched and v = 'a' then update set c = v || y when not matched by source and a = 10 then delete returning a, c, k, v, x

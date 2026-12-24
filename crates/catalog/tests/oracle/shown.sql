--# shown
a int, b int, c text, "Odd col" int, "check" bool, d date, ts timestamp, tz timestamptz, f float8, r real, n numeric(6, 2), v varchar(5), h char(3), i2 smallint, i8 bigint, g bool, ar int[], ta text[], j json, jb jsonb, iv interval, u uuid, tm time, tt timetz, by bytea, bi bit(4), vb varbit, ip inet, va varchar(4)[]
check (a > 0)
check (a > 0) no inherit
check (0 < a)
check (a > -1)
check (a > - 1.5)
check (a > -b)
check (- a < + b)
check (a between 1 and 10)
check (a not between 1 and 10)
check (a + b * 2 > 0)
check ((a + b) * 2 > 0)
check (a - (b - 1) > 0)
check (a - b - 1 > 0)
check (a - b + 1 > a % 3)
check (a * b / 2 * (3 * b) > 0)
check (a * (b / 2) > 0)
check (a & b > 0)
check ((a & b) + 1 > 0)
check (a > 0 and b > 0)
check (a > 0 and b > 0 and g)
check (a > 0 and (b > 0 and g))
check (a > 0 or b > 0 and g)
check ((a > 0 or b > 0) and g)
check (not g)
check (not (a > 0 and g))
check (not (a > 0) and not g)
check (not not g)
check (g)
check ("check")
check ("Odd col" > 0)
check (g is true)
check (g is not true and g is false)
check (g is not false or g is unknown or g is not unknown)
check ((a > 0) is true)
check ((a > 0 and g) is not true)
check (a is null)
check (a is not null and c is not null)
check ((a > 0) is null)
check ((a + 1) is not null)
check ((g or a > 1) is not null)
check (a is distinct from b)
check (a is not distinct from b)
check (not (a is distinct from b))
check (g and a is not distinct from 3)
check ((a is distinct from b) = g)
check ((a is not distinct from b) = g)
check ((a is null) = g)
check ((g is true) = (a > b))
check (c = 'x')
check (c = 'it''s')
check (c = E'back\\slash')
check (c <> '')
check (c in ('new', 'done'))
check (c not in ('new', 'done'))
check (v in ('new', 'done'))
check (h in ('a', 'b'))
check (v = 'abc')
check (v = c)
check (v || c = 'abc')
check (c || a = 'abc')
check (h = 'abc')
check (h = v)
check (a in (1))
check (a in (1, 2, 3))
check (a in (1, 2, b))
check (a in (1, -2, b + 1))
check (i8 in (1, 2))
check (n in (1, 2.5))
check (a in (1, 5000000000))
check (f in (1, 2.5))
check (d in ('2020-01-01', '2021-01-01'))
check (a in (i2, 3))
check (i8 in (a, b))
check (c in (v, 'x'))
check (v in (h, 'x'))
check (a = any (ar))
check (a = any (array[1, 2]))
check (a <> all (ar))
check (a > all (array[1, b]))
check (a = any ('{1,2}'))
check (c like any (ta))
check (a + 1 = any (ar))
check (a = any (ar || 1))
check (g = (a = any (ar)))
check (c like 'a%')
check (c not like 'a%')
check (c ilike 'a%')
check (c not ilike 'a%')
check (c like 'a!%' escape '!')
check (c similar to 'a+')
check (c ~ '^[a-z]+$' and c is not null)
check (c !~* 'x')
check (v ~ 'x')
check (v like 'x%')
check (length(c) < 5)
check (length(v) < 5)
check (lower(c) = c)
check (upper(v) = v)
check (coalesce(a, 0) > 0)
check (coalesce(a, i8, 0) > 0)
check (coalesce(c, v, 'x') <> 'y')
check (nullif(a, 0) > 0)
check (nullif(c, '') is not null)
check (greatest(a, b, 1) > least(a, 5))
check (greatest(a, 1.5) > 0)
check (case when a > 0 then true else false end)
check (case when a > 0 then b > 0 end)
check (case a when 1 then b > 0 when 2 then g end)
check (case a when 1 then 'x' else 'y' end = c)
check (case i8 when 1 then 1 when a then 2 else 3 end > 0)
check (case v when 'a' then 1 else 0.5 end > 0)
check (case when a > 0 then case when b > 0 then 1 else 2 end else 3 end > 0)
check (case when g then a end = 1 and case b when 2 then case a when 1 then 2 end end = 2)
check (case a + 1 when 2 then true when 3 then null else g end)
check (a::text = 'x')
check (a::bigint > 0)
check (cast(a as numeric) > 0.5)
check (a::numeric(5, 1) > 0)
check (n::numeric(3, 0) = n)
check (c::varchar = 'x')
check (c::varchar(3) = c)
check ('abc'::varchar(3) = c)
check ('abc'::varchar(2) = c)
check (v::char(2) = 'x')
check (c::char = 'x')
check ((a + b)::text = 'x')
check ((a > 0)::text = 'true')
check ((a > 0 and g)::int = 1)
check ((-a)::text = '1')
check (c::int > 0)
check ((c || 'x')::varchar(9) = 'x')
check (a::float8 / 2 > 0.1)
check (f > 1)
check (f > 1.5)
check (f > 1.5::float8)
check (f > 1e10)
check (f > '1.5')
check (f > -2.5)
check (f = 'NaN' or f = 'infinity')
check (r > 1.5)
check (r = 0.1::real)
check (n > 1)
check (n = round(n))
check (n = round(n, 1))
check (n > 1.50)
check (n > 100::numeric)
check (n > 1.5::numeric(3, 1))
check (n > 5000000000)
check (i8 > 5000000000)
check (i8 > -5000000000)
check (i2 > 1)
check (i2 > 1::smallint)
check (i2 + i8 > a)
check (a + 1.5 > 2)
check (a > '5')
check (a > '-5')
check (true)
check (null)
check (g = true)
check (g = 'f')
check (d >= '2020-01-01')
check (d >= date '2020-01-01')
check (d > ts)
check (d + 1 > '2020-01-01')
check (ts >= '2020-01-01 10:00')
check (tz >= '2020-01-01 10:00+00')
check (ts::date = d)
check (ts::timestamp(3) = ts)
check (iv > '1 day')
check (iv > interval '1 day 02:03')
check (iv > interval '90' minute)
check (iv > interval '1.25' second(1))
check (ts - ts < interval '2 years')
check (tm > '10:00')
check (tt > '10:00+01')
check (tm > '10:00'::time(2))
check (extract(year from d) > 2000)
check (extract('month' from ts) > 1)
check (date_part('year', d) > 2000)
check (date_trunc('month', ts) = ts)
check (ts at time zone 'UTC' > now())
check (tz at time zone 'UTC' > localtimestamp)
check (timezone('UTC', ts) > now())
check ((ts + iv) at time zone 'UTC' > now())
check ((d, d) overlaps (d, d))
check ((ts, iv) overlaps (ts, iv))
check (ts > now())
check (tz > current_timestamp)
check (tz > current_timestamp(2))
check (d <= current_date)
check (tm < localtime)
check (tm < localtime(1))
check (tt < current_time)
check (ts < localtimestamp(0))
check (c = current_user)
check (c = session_user)
check (c = current_schema)
check (c = current_catalog or c = user or c = current_role)
check (c = current_schema())
check (substring(c from 2 for 3) = 'x')
check (substring(c from 2) = 'x')
check (substring(c, 2, 3) = 'x')
check (substr(c, 2) = 'x')
check (substring(c from 'a.c') = 'x')
check (substring(c similar 'a' escape '#') = 'x')
check (position('x' in c) > 0)
check (strpos(c, 'x') > 0)
check (overlay(c placing 'x' from 2) = 'x')
check (overlay(c placing 'x' from 2 for 3) = 'x')
check (trim(c) = c)
check (trim(both 'x' from c) = c)
check (trim(leading from c) = c)
check (trim(trailing 'x' from c) = c)
check (btrim(c) = c)
check (left(c, 1) = right(c, 1))
check (normalize(c) = c)
check (normalize(c, nfd) = c)
check (c is normalized)
check (c is nfkc normalized)
check (c is not normalized)
check (ar[1] = 1)
check (ar[a + 1] = 1)
check (ar[1:2] = ar)
check (ar[:2] = ar[2:])
check ((ar || 5)[2] = 1)
check ((array[1, 2])[a] = 1)
check (ar = array[1, 2])
check (ar = '{1,2}')
check (ar = array[a, null])
check (ta = array['a', c])
check (ar <> array[]::int[])
check (array[[1, 2], [3, 4]] = array[ar, ar])
check (ar @> array[1])
check (ar && '{3}'::int[])
check (array_length(ar, 1) = 2)
check (cardinality(ta) > 1)
check (array[1, 2.5] = array[n])
check (array[1, 2]::text[] = ta)
check (ar::text[] = ta)
check (va = array['a', 'b']::varchar(4)[])
check (va = '{a}')
check (jb ? 'x')
check (jb -> 'a' = '1')
check (jb ->> 'a' = 'x')
check (jb['a'] = '1')
check (jb['a'][0] = '1')
check (jb['a'][a] = '1')
check (jb @> '{"a": 1}')
check (j ->> 'x' = 'y')
check ((jb ->> 'a')::int > 0)
check (jsonb_typeof(jb) = 'object')
check (jsonb_path_exists(jb, '$.a'))
check (jsonb_path_exists(jb, '$.a', '{"x": 1}'))
check (jsonb_path_exists(jb, '$.a', silent => true))
check (concat(a, c) = 'x')
check (concat(variadic ta) = 'x')
check (concat(c, a, null) = 'x')
check (concat(c, 'x', 1) = 'x')
check (format('%s', 'x') = 'x')
check (jsonb_build_object('a', c) = jb)
check (format('%s', c) = 'x')
check (concat_ws(',', c, v) = 'x')
check (iv > make_interval(1))
check (iv > make_interval(days => 3))
check (iv > make_interval(1, 2))
check (iv > make_interval(hours => a, days => 3))
check (u = '6f1c0b3e-7c61-4a8f-9a55-0d7f4f1f3c11')
check (by = '\x0102')
check (by = 'abc'::bytea)
check (length(by) > 1)
check (bi = b'0101')
check (bi & b'1100' = b'0100')
check (vb <> b'01')
check (ip << '10.0.0.0/8')
check (ip = '10.0.0.1')
check (@ a > 1)
check (|/ f > 1)
check (- (a + 1) > 1)
check (-(-a) > 1)
check (a ^ 2 > 1)
check (~a > 1)
check (abs(a) > 1)
check (abs(-1) = a)
check (mod(a, 2) = 1)
check (pg_catalog.lower(c) = c)
check (a operator(pg_catalog.+) 1 > 0)
check (a << 2 > 1 and a >> 1 < 3 and a # b = 1 and a | b = 2)
check ((a = 1) = (b = 2))
check ((not g) = (a > 1))
check (coalesce(g and a > 1, not g, a is null))
check (md5(c || v) = 'x' or left(c, 1) || c = 'y')
check (c || 'a' || v = 'x')
check (c || ('a' || v) = 'x')
check (c = 'é' or c = E'tab\there')
check (jsonb_extract_path(jb, 'a', 'b') = '1')
check (jsonb_extract_path_text(jb, variadic ta) = '1')
check (json_extract_path_text(j, variadic '{a}') = '1')
check (json_extract_path_text(j, 'a') = '1')
check ((jb -> 0) - 1 = '1')
check ((jb -> 'a') - 'x' = '1')
check (jb -> 'a' -> 'b' = '1')
check (jb -> 'a' ->> 'b' = '1')
check (jb -> (a * 2) = '1')
check (jb - 'a' - 'b' = '1')
check (a is distinct from null)
check (null is distinct from a + 1)
check (a is not distinct from null)
check (int8(a) > 0)
check (float8(a) > 0)
check (int4(1.5) = a)
check (float8(1.5) = f)
check (bool(a))
check (int8(a + 1) > 0)
check (text(v) = 'x')
check (date(ts) = d)
check (make_date(year => 2020, month => 1, day => 1) = d)
check (make_date(2020, day => 1, month => a) = d)
check (jsonb_set(jb, '{a}', '1', create_if_missing => false) = jb)
check (jsonb_set(jb, '{a}', '1') = jb)
check (jsonb_set(jb, '{a}', '1', true) = jb)
check (iv > make_interval(years => a, secs => f))
check (v::varchar = 'x')
check (n::numeric = 1)
check (n::numeric::numeric(3, 1) = 1)
check (('1.25 seconds'::interval)::interval(1) < iv)
check (iv::interval(1) < iv)
check (c in ('x'::varchar, 'y'::varchar))
check (v in ('x'::varchar, 'y'::varchar))
check (v in ('x'::text, 'y'::text))
check (jb[a + 1] = '1')
check (jb[v] = '1')
check (jb[c::text] = '1')
check (jb[i2] = '1')
check (null is null)
check ('x' is not null)
check (n > 1.5e300)
check (i8 in (a, b, 1))
int default 1
int default -1
int default '5'
int default 1.5
int default 1 + 2
int default null
int default null::int
int default 5::bigint
int default '7'::text::int
int default (array[3, 4])[2]
int default length('abc')
int default case when true then 1 else 2 end
bigint default 1
bigint default 5000000000
smallint default 1
smallint default '-3'
numeric default 1
numeric default 1.50
numeric default -1.5
numeric(6, 2) default 1
numeric(6, 2) default 1.555
numeric(6, 2) default '1.5'
numeric(6, 2) default null
float8 default 1
float8 default 1.5
float8 default -1.5
float8 default 1e300
real default 0.1
real default '1.5'
text default 'x'
text default ''
text default 'x' || 'y'
text default 'x'::text
text default 5
text default 'x'::varchar
text default upper('x')
text default current_user
text default current_setting('app.tenant')
text default null
varchar default 'x'
varchar(3) default 'x'
varchar(3) default 'x'::varchar
varchar(3) default 'abc'::varchar(2)
varchar(3) default upper('x')
varchar(3) default 'x' || 'y'
varchar(3) default 'x'::text
varchar(3) default null
char(3) default 'x'
char default 'x'
char(3) default 'x'::text
bool default true
bool default false
bool default 'f'
bool default 't'::bool
bool default (1 = 1 or null)
date default '2024-01-02'
date default current_date
date default '2024-01-02'::date + 1
date default now()
date default '2024-01-02'::timestamp
timestamp default '2024-01-02 03:04:05.6'
timestamp default now()
timestamp default localtimestamp
timestamp(0) default localtimestamp
timestamp(0) default '2024-01-02 03:04:05.6'
timestamp(3) default localtimestamp(3)
timestamptz default now()
timestamptz default current_timestamp
timestamptz default clock_timestamp()
timestamptz default (now() at time zone 'utc')
timestamptz default '2024-07-01 12:00+02'
time default '10:00'
timetz default '10:00+01'
interval default '1-2 3 4:05'
interval default make_interval(days => 3)
interval default interval '3' hour
interval(1) default '1.25 seconds'
uuid default gen_random_uuid()
uuid default '6f1c0b3e-7c61-4a8f-9a55-0d7f4f1f3c11'
json default '{}'
jsonb default '{"b": 1, "a": [1, 2]}'
jsonb default '[]'::jsonb
int[] default '{}'
int[] default '{1,2}'
int[] default array[1, 2]
int[] default array[]::int[]
int[] default array[1.5, 2]
text[] default '{a,"b c"}'
text[] default array['a', 'b']
varchar(3)[] default array['a', 'b']
date[] default array['2024-01-02', null]::date[] || '2024-05-06'::date
bytea default '\x01'
bytea default 'abc'
bit(4) default b'0101'
varbit default b'01'
inet default '10.0.0.1'
cidr default '10.0.0.0/8'
money default '9.99'
name default 'x'
"char" default 'x'
interval(1) default '1.25 seconds'::interval
interval year default interval '1 year 2 months'
interval year default '1 year 2 months'
bigint default int8(5)
interval(1) default null
interval year default null
interval(1) default null::interval(1)
interval(1) default null::interval

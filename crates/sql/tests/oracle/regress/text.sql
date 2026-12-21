-- Ported from PostgreSQL 17 src/test/regress/sql/text.sql (PostgreSQL
-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then
-- each query statement, described; 0 left out that use a psql
-- variable (0) or fail in Postgres only for an object of the suite
-- not ported.
CREATE TABLE CHAR_TBL(f1 char(4));
CREATE TABLE FLOAT8_TBL(f1 float8);
CREATE TABLE INT2_TBL(f1 int2);
CREATE TABLE INT4_TBL(f1 int4);
CREATE TABLE INT8_TBL(q1 int8, q2 int8);
CREATE TABLE TEXT_TBL (f1 text);
CREATE TABLE VARCHAR_TBL(f1 varchar(4));
--# describe
SELECT text 'this is a text string' = text 'this is a text string' AS true
--# describe
SELECT text 'this is a text string' = text 'this is a text strin' AS false
--# describe
SELECT * FROM TEXT_TBL
--# describe
select length(42)
--# describe
select 'four: '::text || 2+2
--# describe
select 'four: ' || 2+2
--# describe
select 3 || 4.0
--# describe
select concat('one')
--# describe
select concat(1,2,3,'hello',true, false, to_date('20100309','YYYYMMDD'))
--# describe
select concat_ws('#','one')
--# describe
select concat_ws('#',1,2,3,'hello',true, false, to_date('20100309','YYYYMMDD'))
--# describe
select concat_ws(',',10,20,null,30)
--# describe
select concat_ws('',10,20,null,30)
--# describe
select concat_ws(NULL,10,20,null,30) is null
--# describe
select reverse('abcde')
--# describe
select i, left('ahoj', i), right('ahoj', i) from generate_series(-5, 5) t(i) order by i
--# describe
select left('ahoj', (-2147483648)::int4), right('ahoj', (-2147483648)::int4)
--# describe
select quote_literal('')
--# describe
select quote_literal('abc''')
--# describe
select quote_literal(e'\\')
--# describe
select concat(variadic array[1,2,3])
--# describe
select concat_ws(',', variadic array[1,2,3])
--# describe
select concat_ws(',', variadic NULL::int[])
--# describe
select concat(variadic NULL::int[]) is NULL
--# describe
select concat(variadic '{}'::int[]) = ''
--# describe
select concat_ws(',', variadic 10)
--# describe
select format(NULL)
--# describe
select format('Hello')
--# describe
select format('Hello %s', 'World')
--# describe
select format('Hello %%')
--# describe
select format('Hello %%%%')
--# describe
select format('Hello %s %s', 'World')
--# describe
select format('Hello %s')
--# describe
select format('Hello %x', 20)
--# describe
select format('INSERT INTO %I VALUES(%L,%L)', 'mytab', 10, 'Hello')
--# describe
select format('%s%s%s','Hello', NULL,'World')
--# describe
select format('INSERT INTO %I VALUES(%L,%L)', 'mytab', 10, NULL)
--# describe
select format('INSERT INTO %I VALUES(%L,%L)', 'mytab', NULL, 'Hello')
--# describe
select format('INSERT INTO %I VALUES(%L,%L)', NULL, 10, 'Hello')
--# describe
select format('%1$s %3$s', 1, 2, 3)
--# describe
select format('%1$s %12$s', 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12)
--# describe
select format('%1$s %4$s', 1, 2, 3)
--# describe
select format('%1$s %13$s', 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12)
--# describe
select format('%0$s', 'Hello')
--# describe
select format('%*0$s', 'Hello')
--# describe
select format('%1$', 1)
--# describe
select format('%1$1', 1)
--# describe
select format('Hello %s %1$s %s', 'World', 'Hello again')
--# describe
select format('Hello %s %s, %2$s %2$s', 'World', 'Hello again')
--# describe
select format('%s, %s', variadic array['Hello','World'])
--# describe
select format('%s, %s', variadic array[1, 2])
--# describe
select format('%s, %s', variadic array[true, false])
--# describe
select format('%s, %s', variadic array[true, false]::text[])
--# describe
select format('%2$s, %1$s', variadic array['first', 'second'])
--# describe
select format('%2$s, %1$s', variadic array[1, 2])
--# describe
select format('Hello', variadic NULL::int[])
--# describe
select format(string_agg('%s',','), variadic array_agg(i))
from generate_series(1,200) g(i)
--# describe
select format('>>%10s<<', 'Hello')
--# describe
select format('>>%10s<<', NULL)
--# describe
select format('>>%10s<<', '')
--# describe
select format('>>%-10s<<', '')
--# describe
select format('>>%-10s<<', 'Hello')
--# describe
select format('>>%-10s<<', NULL)
--# describe
select format('>>%1$10s<<', 'Hello')
--# describe
select format('>>%1$-10I<<', 'Hello')
--# describe
select format('>>%2$*1$L<<', 10, 'Hello')
--# describe
select format('>>%2$*1$L<<', 10, NULL)
--# describe
select format('>>%2$*1$L<<', -10, NULL)
--# describe
select format('>>%*s<<', 10, 'Hello')
--# describe
select format('>>%*1$s<<', 10, 'Hello')
--# describe
select format('>>%-s<<', 'Hello')
--# describe
select format('>>%10L<<', NULL)
--# describe
select format('>>%2$*1$L<<', NULL, 'Hello')
--# describe
select format('>>%2$*1$L<<', 0, 'Hello')

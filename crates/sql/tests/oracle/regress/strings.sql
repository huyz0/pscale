-- Ported from PostgreSQL 17 src/test/regress/sql/strings.sql (PostgreSQL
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
CREATE TABLE texttest (a text PRIMARY KEY, b int);
CREATE TABLE byteatest (a bytea PRIMARY KEY, b int);
CREATE TABLE toasttest(f1 text);
--# describe
SELECT 'first line'
' - next line'
	' - third line'
	AS "Three lines to one"
--# describe
SELECT 'first line'
' - next line' 
' - third line'
	AS "Illegal comment within continuation"
--# describe
SELECT U&'d\0061t\+000061' AS U&"d\0061t\+000061"
--# describe
SELECT U&'d!0061t\+000061' UESCAPE '!' AS U&"d*0061t\+000061" UESCAPE '*'
--# describe
SELECT U&'a\\b' AS "a\b"
--# describe
SELECT U&'wrong: \+0061'
--# describe
SELECT U&'wrong: +0061' UESCAPE +
--# describe
SELECT U&'wrong: +0061' UESCAPE '+'
--# describe
SELECT U&'wrong: \db99'
--# describe
SELECT U&'wrong: \db99xy'
--# describe
SELECT U&'wrong: \db99\\'
--# describe
SELECT U&'wrong: \db99\0061'
--# describe
SELECT U&'wrong: \+00db99\+000061'
--# describe
SELECT U&'wrong: \+2FFFFF'
--# describe
SELECT E'd\u0061t\U00000061' AS "data"
--# describe
SELECT E'a\\b' AS "a\b"
--# describe
SELECT E'wrong: \u061'
--# describe
SELECT E'wrong: \U0061'
--# describe
SELECT E'wrong: \udb99'
--# describe
SELECT E'wrong: \udb99xy'
--# describe
SELECT E'wrong: \udb99\\'
--# describe
SELECT E'wrong: \udb99\u0061'
--# describe
SELECT E'wrong: \U0000db99\U00000061'
--# describe
SELECT E'wrong: \U002FFFFF'
--# describe
SELECT U&'d\0061t\+000061' AS U&"d\0061t\+000061"
--# describe
SELECT U&'d!0061t\+000061' UESCAPE '!' AS U&"d*0061t\+000061" UESCAPE '*'
--# describe
SELECT U&'wrong: \+0061'
--# describe
SELECT U&'wrong: +0061' UESCAPE '+'
--# describe
SELECT E'\\xDeAdBeEf'::bytea
--# describe
SELECT E'\\x De Ad Be Ef '::bytea
--# describe
SELECT E'\\xDeAdBeE'::bytea
--# describe
SELECT E'\\xDeAdBeEx'::bytea
--# describe
SELECT E'\\xDe00BeEf'::bytea
--# describe
SELECT E'DeAdBeEf'::bytea
--# describe
SELECT E'De\\000dBeEf'::bytea
--# describe
SELECT E'De\123dBeEf'::bytea
--# describe
SELECT E'De\\123dBeEf'::bytea
--# describe
SELECT E'De\\678dBeEf'::bytea
--# describe
SELECT E'\\xDeAdBeEf'::bytea
--# describe
SELECT E'\\x De Ad Be Ef '::bytea
--# describe
SELECT E'\\xDe00BeEf'::bytea
--# describe
SELECT E'DeAdBeEf'::bytea
--# describe
SELECT E'De\\000dBeEf'::bytea
--# describe
SELECT E'De\\123dBeEf'::bytea
--# describe
SELECT pg_input_is_valid(E'\\xDeAdBeE', 'bytea')
--# describe
SELECT * FROM pg_input_error_info(E'\\xDeAdBeE', 'bytea')
--# describe
SELECT * FROM pg_input_error_info(E'\\xDeAdBeEx', 'bytea')
--# describe
SELECT * FROM pg_input_error_info(E'foo\\99bar', 'bytea')
--# describe
SELECT CAST(f1 AS text) AS "text(char)" FROM CHAR_TBL
--# describe
SELECT CAST(f1 AS text) AS "text(varchar)" FROM VARCHAR_TBL
--# describe
SELECT CAST(name 'namefield' AS text) AS "text(name)"
--# describe
SELECT CAST(f1 AS char(10)) AS "char(text)" FROM TEXT_TBL
--# describe
SELECT CAST(f1 AS char(20)) AS "char(text)" FROM TEXT_TBL
--# describe
SELECT CAST(f1 AS char(10)) AS "char(varchar)" FROM VARCHAR_TBL
--# describe
SELECT CAST(name 'namefield' AS char(10)) AS "char(name)"
--# describe
SELECT CAST(f1 AS varchar) AS "varchar(text)" FROM TEXT_TBL
--# describe
SELECT CAST(f1 AS varchar) AS "varchar(char)" FROM CHAR_TBL
--# describe
SELECT CAST(name 'namefield' AS varchar) AS "varchar(name)"
--# describe
SELECT TRIM(BOTH FROM '  bunch o blanks  ') = 'bunch o blanks' AS "bunch o blanks"
--# describe
SELECT TRIM(LEADING FROM '  bunch o blanks  ') = 'bunch o blanks  ' AS "bunch o blanks  "
--# describe
SELECT TRIM(TRAILING FROM '  bunch o blanks  ') = '  bunch o blanks' AS "  bunch o blanks"
--# describe
SELECT TRIM(BOTH 'x' FROM 'xxxxxsome Xsxxxxx') = 'some Xs' AS "some Xs"
--# describe
SELECT SUBSTRING('1234567890' FROM 3) = '34567890' AS "34567890"
--# describe
SELECT SUBSTRING('1234567890' FROM 4 FOR 3) = '456' AS "456"
--# describe
SELECT SUBSTRING('string' FROM 2 FOR 2147483646) AS "tring"
--# describe
SELECT SUBSTRING('string' FROM -10 FOR 2147483646) AS "string"
--# describe
SELECT SUBSTRING('string' FROM -10 FOR -2147483646) AS "error"
--# describe
SELECT SUBSTRING('abcdefg' SIMILAR 'a#"(b_d)#"%' ESCAPE '#') AS "bcd"
--# describe
SELECT SUBSTRING('abcdefg' FROM 'a#"(b_d)#"%' FOR '#') AS "bcd"
--# describe
SELECT SUBSTRING('abcdefg' SIMILAR '#"(b_d)#"%' ESCAPE '#') IS NULL AS "True"
--# describe
SELECT SUBSTRING('abcdefg' SIMILAR '%' ESCAPE NULL) IS NULL AS "True"
--# describe
SELECT SUBSTRING(NULL SIMILAR '%' ESCAPE '#') IS NULL AS "True"
--# describe
SELECT SUBSTRING('abcdefg' SIMILAR NULL ESCAPE '#') IS NULL AS "True"
--# describe
SELECT SUBSTRING('abcdefg' SIMILAR 'a#"%#"g' ESCAPE '#') AS "bcdef"
--# describe
SELECT SUBSTRING('abcdefg' SIMILAR 'a*#"%#"g*' ESCAPE '#') AS "abcdefg"
--# describe
SELECT SUBSTRING('abcdefg' SIMILAR 'a|b#"%#"g' ESCAPE '#') AS "bcdef"
--# describe
SELECT SUBSTRING('abcdefg' SIMILAR 'a#"%#"x|g' ESCAPE '#') AS "bcdef"
--# describe
SELECT SUBSTRING('abcdefg' SIMILAR 'a#"%|ab#"g' ESCAPE '#') AS "bcdef"
--# describe
SELECT SUBSTRING('abcdefg' SIMILAR 'a*#"%#"g*#"x' ESCAPE '#') AS "error"
--# describe
SELECT SUBSTRING('abcdefg' SIMILAR 'a#"%g' ESCAPE '#') AS "bcdefg"
--# describe
SELECT SUBSTRING('abcdefg' SIMILAR 'a%g' ESCAPE '#') AS "abcdefg"
--# describe
SELECT SUBSTRING('abcdefg' FROM 'c.e') AS "cde"
--# describe
SELECT SUBSTRING('abcdefg' FROM 'b(.*)f') AS "cde"
--# describe
SELECT SUBSTRING('foo' FROM 'foo(bar)?') IS NULL AS t
--# describe
SELECT 'abcdefg' SIMILAR TO '_bcd%' AS true
--# describe
SELECT 'abcdefg' SIMILAR TO 'bcd%' AS false
--# describe
SELECT 'abcdefg' SIMILAR TO '_bcd#%' ESCAPE '#' AS false
--# describe
SELECT 'abcd%' SIMILAR TO '_bcd#%' ESCAPE '#' AS true
--# describe
SELECT 'abcdefg' SIMILAR TO '_bcd\%' AS false
--# describe
SELECT 'abcd\efg' SIMILAR TO '_bcd\%' ESCAPE '' AS true
--# describe
SELECT 'abcdefg' SIMILAR TO '_bcd%' ESCAPE NULL AS null
--# describe
SELECT 'abcdefg' SIMILAR TO '_bcd#%' ESCAPE '##' AS error
--# describe
SELECT regexp_replace('1112223333', E'(\\d{3})(\\d{3})(\\d{4})', E'(\\1) \\2-\\3')
--# describe
SELECT regexp_replace('foobarrbazz', E'(.)\\1', E'X\\&Y', 'g')
--# describe
SELECT regexp_replace('foobarrbazz', E'(.)\\1', E'X\\\\Y', 'g')
--# describe
SELECT regexp_replace('foobarrbazz', E'(.)\\1', E'X\\Y\\1Z\\')
--# describe
SELECT regexp_replace('AAA   BBB   CCC   ', E'\\s+', ' ', 'g')
--# describe
SELECT regexp_replace('AAA', '^|$', 'Z', 'g')
--# describe
SELECT regexp_replace('AAA aaa', 'A+', 'Z', 'gi')
--# describe
SELECT regexp_replace('AAA aaa', 'A+', 'Z', 'z')
--# describe
SELECT regexp_replace('A PostgreSQL function', 'A|e|i|o|u', 'X', 1)
--# describe
SELECT regexp_replace('A PostgreSQL function', 'A|e|i|o|u', 'X', 1, 2)
--# describe
SELECT regexp_replace('A PostgreSQL function', 'a|e|i|o|u', 'X', 1, 0, 'i')
--# describe
SELECT regexp_replace('A PostgreSQL function', 'a|e|i|o|u', 'X', 1, 1, 'i')
--# describe
SELECT regexp_replace('A PostgreSQL function', 'a|e|i|o|u', 'X', 1, 2, 'i')
--# describe
SELECT regexp_replace('A PostgreSQL function', 'a|e|i|o|u', 'X', 1, 3, 'i')
--# describe
SELECT regexp_replace('A PostgreSQL function', 'a|e|i|o|u', 'X', 1, 9, 'i')
--# describe
SELECT regexp_replace('A PostgreSQL function', 'A|e|i|o|u', 'X', 7, 0, 'i')
--# describe
SELECT regexp_replace('A PostgreSQL function', 'a|e|i|o|u', 'X', 1, 1, 'g')
--# describe
SELECT regexp_replace('A PostgreSQL function', 'a|e|i|o|u', 'X', -1, 0, 'i')
--# describe
SELECT regexp_replace('A PostgreSQL function', 'a|e|i|o|u', 'X', 1, -1, 'i')
--# describe
SELECT regexp_replace('A PostgreSQL function', 'a|e|i|o|u', 'X', '1')
--# describe
SELECT regexp_count('123123123123123', '(12)3')
--# describe
SELECT regexp_count('123123123123', '123', 1)
--# describe
SELECT regexp_count('123123123123', '123', 3)
--# describe
SELECT regexp_count('123123123123', '123', 33)
--# describe
SELECT regexp_count('ABCABCABCABC', 'Abc', 1, '')
--# describe
SELECT regexp_count('ABCABCABCABC', 'Abc', 1, 'i')
--# describe
SELECT regexp_count('123123123123', '123', 0)
--# describe
SELECT regexp_count('123123123123', '123', -3)
--# describe
SELECT regexp_like('Steven', '^Ste(v|ph)en$')
--# describe
SELECT regexp_like('a'||CHR(10)||'d', 'a.d', 'n')
--# describe
SELECT regexp_like('a'||CHR(10)||'d', 'a.d', 's')
--# describe
SELECT regexp_like('abc', ' a . c ', 'x')
--# describe
SELECT regexp_like('abc', 'a.c', 'g')
--# describe
SELECT regexp_instr('abcdefghi', 'd.f')
--# describe
SELECT regexp_instr('abcdefghi', 'd.q')
--# describe
SELECT regexp_instr('abcabcabc', 'a.c')
--# describe
SELECT regexp_instr('abcabcabc', 'a.c', 2)
--# describe
SELECT regexp_instr('abcabcabc', 'a.c', 1, 3)
--# describe
SELECT regexp_instr('abcabcabc', 'a.c', 1, 4)
--# describe
SELECT regexp_instr('abcabcabc', 'A.C', 1, 2, 0, 'i')
--# describe
SELECT regexp_instr('1234567890', '(123)(4(56)(78))', 1, 1, 0, 'i', 0)
--# describe
SELECT regexp_instr('1234567890', '(123)(4(56)(78))', 1, 1, 0, 'i', 1)
--# describe
SELECT regexp_instr('1234567890', '(123)(4(56)(78))', 1, 1, 0, 'i', 2)
--# describe
SELECT regexp_instr('1234567890', '(123)(4(56)(78))', 1, 1, 0, 'i', 3)
--# describe
SELECT regexp_instr('1234567890', '(123)(4(56)(78))', 1, 1, 0, 'i', 4)
--# describe
SELECT regexp_instr('1234567890', '(123)(4(56)(78))', 1, 1, 0, 'i', 5)
--# describe
SELECT regexp_instr('1234567890', '(123)(4(56)(78))', 1, 1, 1, 'i', 0)
--# describe
SELECT regexp_instr('1234567890', '(123)(4(56)(78))', 1, 1, 1, 'i', 1)
--# describe
SELECT regexp_instr('1234567890', '(123)(4(56)(78))', 1, 1, 1, 'i', 2)
--# describe
SELECT regexp_instr('1234567890', '(123)(4(56)(78))', 1, 1, 1, 'i', 3)
--# describe
SELECT regexp_instr('1234567890', '(123)(4(56)(78))', 1, 1, 1, 'i', 4)
--# describe
SELECT regexp_instr('1234567890', '(123)(4(56)(78))', 1, 1, 1, 'i', 5)
--# describe
SELECT regexp_instr('foo', 'foo(bar)?', 1, 1, 0, '', 1)
--# describe
SELECT regexp_instr('abcabcabc', 'a.c', 0, 1)
--# describe
SELECT regexp_instr('abcabcabc', 'a.c', 1, 0)
--# describe
SELECT regexp_instr('abcabcabc', 'a.c', 1, 1, -1)
--# describe
SELECT regexp_instr('abcabcabc', 'a.c', 1, 1, 2)
--# describe
SELECT regexp_instr('abcabcabc', 'a.c', 1, 1, 0, 'g')
--# describe
SELECT regexp_instr('abcabcabc', 'a.c', 1, 1, 0, '', -1)
--# describe
SELECT regexp_substr('abcdefghi', 'd.f')
--# describe
SELECT regexp_substr('abcdefghi', 'd.q') IS NULL AS t
--# describe
SELECT regexp_substr('abcabcabc', 'a.c')
--# describe
SELECT regexp_substr('abcabcabc', 'a.c', 2)
--# describe
SELECT regexp_substr('abcabcabc', 'a.c', 1, 3)
--# describe
SELECT regexp_substr('abcabcabc', 'a.c', 1, 4) IS NULL AS t
--# describe
SELECT regexp_substr('abcabcabc', 'A.C', 1, 2, 'i')
--# describe
SELECT regexp_substr('1234567890', '(123)(4(56)(78))', 1, 1, 'i', 0)
--# describe
SELECT regexp_substr('1234567890', '(123)(4(56)(78))', 1, 1, 'i', 1)
--# describe
SELECT regexp_substr('1234567890', '(123)(4(56)(78))', 1, 1, 'i', 2)
--# describe
SELECT regexp_substr('1234567890', '(123)(4(56)(78))', 1, 1, 'i', 3)
--# describe
SELECT regexp_substr('1234567890', '(123)(4(56)(78))', 1, 1, 'i', 4)
--# describe
SELECT regexp_substr('1234567890', '(123)(4(56)(78))', 1, 1, 'i', 5) IS NULL AS t
--# describe
SELECT regexp_substr('foo', 'foo(bar)?', 1, 1, '', 1) IS NULL AS t
--# describe
SELECT regexp_substr('abcabcabc', 'a.c', 0, 1)
--# describe
SELECT regexp_substr('abcabcabc', 'a.c', 1, 0)
--# describe
SELECT regexp_substr('abcabcabc', 'a.c', 1, 1, 'g')
--# describe
SELECT regexp_substr('abcabcabc', 'a.c', 1, 1, '', -1)
--# describe
SELECT regexp_matches('foObARbEqUEbAz', $re$(bar)(beque)$re$, 'i')
--# describe
SELECT regexp_matches('foobarbequebazilbarfbonk', $re$(b[^b]+)(b[^b]+)$re$, 'g')
--# describe
SELECT regexp_matches('foobarbequebaz', $re$(bar)(.*)(beque)$re$)
--# describe
SELECT regexp_matches('foobarbequebaz', $re$(bar)(.+)(beque)$re$)
--# describe
SELECT regexp_matches('foobarbequebaz', $re$(bar)(.+)?(beque)$re$)
--# describe
SELECT regexp_matches('foobarbequebaz', $re$barbeque$re$)
--# describe
SELECT regexp_matches('foo' || chr(10) || 'bar' || chr(10) || 'bequq' || chr(10) || 'baz', '^', 'mg')
--# describe
SELECT regexp_matches('foo' || chr(10) || 'bar' || chr(10) || 'bequq' || chr(10) || 'baz', '$', 'mg')
--# describe
SELECT regexp_matches('1' || chr(10) || '2' || chr(10) || '3' || chr(10) || '4' || chr(10), '^.?', 'mg')
--# describe
SELECT regexp_matches(chr(10) || '1' || chr(10) || '2' || chr(10) || '3' || chr(10) || '4' || chr(10), '.?$', 'mg')
--# describe
SELECT regexp_matches(chr(10) || '1' || chr(10) || '2' || chr(10) || '3' || chr(10) || '4', '.?$', 'mg')
--# describe
SELECT regexp_matches('foobarbequebaz', $re$(bar)(beque)$re$, 'gz')
--# describe
SELECT regexp_matches('foobarbequebaz', $re$(barbeque$re$)
--# describe
SELECT regexp_matches('foobarbequebaz', $re$(bar)(beque){2,1}$re$)
--# describe
SELECT foo, length(foo) FROM regexp_split_to_table('the quick brown fox jumps over the lazy dog', $re$\s+$re$) AS foo
--# describe
SELECT regexp_split_to_array('the quick brown fox jumps over the lazy dog', $re$\s+$re$)
--# describe
SELECT foo, length(foo) FROM regexp_split_to_table('the quick brown fox jumps over the lazy dog', $re$\s*$re$) AS foo
--# describe
SELECT regexp_split_to_array('the quick brown fox jumps over the lazy dog', $re$\s*$re$)
--# describe
SELECT foo, length(foo) FROM regexp_split_to_table('the quick brown fox jumps over the lazy dog', '') AS foo
--# describe
SELECT regexp_split_to_array('the quick brown fox jumps over the lazy dog', '')
--# describe
SELECT foo, length(foo) FROM regexp_split_to_table('thE QUick bROWn FOx jUMPs ovEr The lazy dOG', 'e', 'i') AS foo
--# describe
SELECT regexp_split_to_array('thE QUick bROWn FOx jUMPs ovEr The lazy dOG', 'e', 'i')
--# describe
SELECT foo, length(foo) FROM regexp_split_to_table('the quick brown fox jumps over the lazy dog', 'nomatch') AS foo
--# describe
SELECT regexp_split_to_array('the quick brown fox jumps over the lazy dog', 'nomatch')
--# describe
SELECT regexp_split_to_array('123456','1')
--# describe
SELECT regexp_split_to_array('123456','6')
--# describe
SELECT regexp_split_to_array('123456','.')
--# describe
SELECT regexp_split_to_array('123456','')
--# describe
SELECT regexp_split_to_array('123456','(?:)')
--# describe
SELECT regexp_split_to_array('1','')
--# describe
SELECT foo, length(foo) FROM regexp_split_to_table('thE QUick bROWn FOx jUMPs ovEr The lazy dOG', 'e', 'zippy') AS foo
--# describe
SELECT regexp_split_to_array('thE QUick bROWn FOx jUMPs ovEr The lazy dOG', 'e', 'iz')
--# describe
SELECT foo, length(foo) FROM regexp_split_to_table('thE QUick bROWn FOx jUMPs ovEr The lazy dOG', 'e', 'g') AS foo
--# describe
SELECT regexp_split_to_array('thE QUick bROWn FOx jUMPs ovEr The lazy dOG', 'e', 'g')
--# describe
SELECT POSITION('5' IN '1234567890') = '5' AS "5"
--# describe
SELECT OVERLAY('abcdef' PLACING '45' FROM 4) AS "abc45f"
--# describe
SELECT OVERLAY('yabadoo' PLACING 'daba' FROM 5) AS "yabadaba"
--# describe
SELECT OVERLAY('yabadoo' PLACING 'daba' FROM 5 FOR 0) AS "yabadabadoo"
--# describe
SELECT OVERLAY('babosa' PLACING 'ubb' FROM 2 FOR 4) AS "bubba"
--# describe
SELECT 'hawkeye' LIKE 'h%' AS "true"
--# describe
SELECT 'hawkeye' NOT LIKE 'h%' AS "false"
--# describe
SELECT 'hawkeye' LIKE 'H%' AS "false"
--# describe
SELECT 'hawkeye' NOT LIKE 'H%' AS "true"
--# describe
SELECT 'hawkeye' LIKE 'indio%' AS "false"
--# describe
SELECT 'hawkeye' NOT LIKE 'indio%' AS "true"
--# describe
SELECT 'hawkeye' LIKE 'h%eye' AS "true"
--# describe
SELECT 'hawkeye' NOT LIKE 'h%eye' AS "false"
--# describe
SELECT 'indio' LIKE '_ndio' AS "true"
--# describe
SELECT 'indio' NOT LIKE '_ndio' AS "false"
--# describe
SELECT 'indio' LIKE 'in__o' AS "true"
--# describe
SELECT 'indio' NOT LIKE 'in__o' AS "false"
--# describe
SELECT 'indio' LIKE 'in_o' AS "false"
--# describe
SELECT 'indio' NOT LIKE 'in_o' AS "true"
--# describe
SELECT 'abc'::name LIKE '_b_' AS "true"
--# describe
SELECT 'abc'::name NOT LIKE '_b_' AS "false"
--# describe
SELECT 'abc'::bytea LIKE '_b_'::bytea AS "true"
--# describe
SELECT 'abc'::bytea NOT LIKE '_b_'::bytea AS "false"
--# describe
SELECT 'hawkeye' LIKE 'h%' ESCAPE '#' AS "true"
--# describe
SELECT 'hawkeye' NOT LIKE 'h%' ESCAPE '#' AS "false"
--# describe
SELECT 'indio' LIKE 'ind_o' ESCAPE '$' AS "true"
--# describe
SELECT 'indio' NOT LIKE 'ind_o' ESCAPE '$' AS "false"
--# describe
SELECT 'h%' LIKE 'h#%' ESCAPE '#' AS "true"
--# describe
SELECT 'h%' NOT LIKE 'h#%' ESCAPE '#' AS "false"
--# describe
SELECT 'h%wkeye' LIKE 'h#%' ESCAPE '#' AS "false"
--# describe
SELECT 'h%wkeye' NOT LIKE 'h#%' ESCAPE '#' AS "true"
--# describe
SELECT 'h%wkeye' LIKE 'h#%%' ESCAPE '#' AS "true"
--# describe
SELECT 'h%wkeye' NOT LIKE 'h#%%' ESCAPE '#' AS "false"
--# describe
SELECT 'h%awkeye' LIKE 'h#%a%k%e' ESCAPE '#' AS "true"
--# describe
SELECT 'h%awkeye' NOT LIKE 'h#%a%k%e' ESCAPE '#' AS "false"
--# describe
SELECT 'indio' LIKE '_ndio' ESCAPE '$' AS "true"
--# describe
SELECT 'indio' NOT LIKE '_ndio' ESCAPE '$' AS "false"
--# describe
SELECT 'i_dio' LIKE 'i$_d_o' ESCAPE '$' AS "true"
--# describe
SELECT 'i_dio' NOT LIKE 'i$_d_o' ESCAPE '$' AS "false"
--# describe
SELECT 'i_dio' LIKE 'i$_nd_o' ESCAPE '$' AS "false"
--# describe
SELECT 'i_dio' NOT LIKE 'i$_nd_o' ESCAPE '$' AS "true"
--# describe
SELECT 'i_dio' LIKE 'i$_d%o' ESCAPE '$' AS "true"
--# describe
SELECT 'i_dio' NOT LIKE 'i$_d%o' ESCAPE '$' AS "false"
--# describe
SELECT 'a_c'::bytea LIKE 'a$__'::bytea ESCAPE '$'::bytea AS "true"
--# describe
SELECT 'a_c'::bytea NOT LIKE 'a$__'::bytea ESCAPE '$'::bytea AS "false"
--# describe
SELECT 'maca' LIKE 'm%aca' ESCAPE '%' AS "true"
--# describe
SELECT 'maca' NOT LIKE 'm%aca' ESCAPE '%' AS "false"
--# describe
SELECT 'ma%a' LIKE 'm%a%%a' ESCAPE '%' AS "true"
--# describe
SELECT 'ma%a' NOT LIKE 'm%a%%a' ESCAPE '%' AS "false"
--# describe
SELECT 'bear' LIKE 'b_ear' ESCAPE '_' AS "true"
--# describe
SELECT 'bear' NOT LIKE 'b_ear' ESCAPE '_' AS "false"
--# describe
SELECT 'be_r' LIKE 'b_e__r' ESCAPE '_' AS "true"
--# describe
SELECT 'be_r' NOT LIKE 'b_e__r' ESCAPE '_' AS "false"
--# describe
SELECT 'be_r' LIKE '__e__r' ESCAPE '_' AS "false"
--# describe
SELECT 'be_r' NOT LIKE '__e__r' ESCAPE '_' AS "true"
--# describe
SELECT 'hawkeye' ILIKE 'h%' AS "true"
--# describe
SELECT 'hawkeye' NOT ILIKE 'h%' AS "false"
--# describe
SELECT 'hawkeye' ILIKE 'H%' AS "true"
--# describe
SELECT 'hawkeye' NOT ILIKE 'H%' AS "false"
--# describe
SELECT 'hawkeye' ILIKE 'H%Eye' AS "true"
--# describe
SELECT 'hawkeye' NOT ILIKE 'H%Eye' AS "false"
--# describe
SELECT 'Hawkeye' ILIKE 'h%' AS "true"
--# describe
SELECT 'Hawkeye' NOT ILIKE 'h%' AS "false"
--# describe
SELECT 'ABC'::name ILIKE '_b_' AS "true"
--# describe
SELECT 'ABC'::name NOT ILIKE '_b_' AS "false"
--# describe
SELECT 'foo' LIKE '_%' as t, 'f' LIKE '_%' as t, '' LIKE '_%' as f
--# describe
SELECT 'foo' LIKE '%_' as t, 'f' LIKE '%_' as t, '' LIKE '%_' as f
--# describe
SELECT 'foo' LIKE '__%' as t, 'foo' LIKE '___%' as t, 'foo' LIKE '____%' as f
--# describe
SELECT 'foo' LIKE '%__' as t, 'foo' LIKE '%___' as t, 'foo' LIKE '%____' as f
--# describe
SELECT 'jack' LIKE '%____%' AS t
--# describe
SELECT * FROM texttest WHERE a LIKE '%1%'
--# describe
SELECT * FROM byteatest WHERE a LIKE '%1%'
--# describe
SELECT 'unknown' || ' and unknown' AS "Concat unknown types"
--# describe
SELECT text 'text' || ' and unknown' AS "Concat text to unknown type"
--# describe
SELECT char(20) 'characters' || ' and text' AS "Concat char to unknown type"
--# describe
SELECT text 'text' || char(20) ' and characters' AS "Concat text to char"
--# describe
SELECT text 'text' || varchar ' and varchar' AS "Concat text to varchar"
--# describe
insert into toasttest values(repeat('1234567890',10000))
--# describe
insert into toasttest values(repeat('1234567890',10000))
--# describe
insert into toasttest values(repeat('1234567890',10000))
--# describe
insert into toasttest values(repeat('1234567890',10000))
--# describe
SELECT substr(f1, -1, 5) from toasttest
--# describe
SELECT substr(f1, 5, -1) from toasttest
--# describe
SELECT substr(f1, 99995) from toasttest
--# describe
SELECT substr(f1, 99995, 10) from toasttest
--# describe
INSERT INTO toasttest values (repeat('1234567890',300))
--# describe
INSERT INTO toasttest values (repeat('1234567890',300))
--# describe
INSERT INTO toasttest values (repeat('1234567890',300))
--# describe
INSERT INTO toasttest values (repeat('1234567890',300))
--# describe
SELECT pg_relation_size(reltoastrelid) = 0 AS is_empty
  FROM pg_class where relname = 'toasttest'
--# describe
INSERT INTO toasttest values (repeat('1234567890',300))
--# describe
INSERT INTO toasttest values (repeat('1234567890',300))
--# describe
INSERT INTO toasttest values (repeat('1234567890',300))
--# describe
INSERT INTO toasttest values (repeat('1234567890',300))
--# describe
SELECT pg_relation_size(reltoastrelid) = 0 AS is_empty
  FROM pg_class where relname = 'toasttest'
--# describe
insert into toasttest values(decode(repeat('1234567890',10000),'escape'))
--# describe
insert into toasttest values(decode(repeat('1234567890',10000),'escape'))
--# describe
insert into toasttest values(decode(repeat('1234567890',10000),'escape'))
--# describe
insert into toasttest values(decode(repeat('1234567890',10000),'escape'))
--# describe
SELECT substr(f1, -1, 5) from toasttest
--# describe
SELECT substr(f1, 5, -1) from toasttest
--# describe
SELECT substr(f1, 99995) from toasttest
--# describe
SELECT substr(f1, 99995, 10) from toasttest
--# describe
INSERT INTO toasttest VALUES('x')
--# describe
SELECT length(c), c::text FROM toasttest
--# describe
SELECT c FROM toasttest
--# describe
SELECT length('abcdef') AS "length_6"
--# describe
SELECT strpos('abcdef', 'cd') AS "pos_3"
--# describe
SELECT strpos('abcdef', 'xy') AS "pos_0"
--# describe
SELECT strpos('abcdef', '') AS "pos_1"
--# describe
SELECT strpos('', 'xy') AS "pos_0"
--# describe
SELECT strpos('', '') AS "pos_1"
--# describe
SELECT replace('abcdef', 'de', '45') AS "abc45f"
--# describe
SELECT replace('yabadabadoo', 'ba', '123') AS "ya123da123doo"
--# describe
SELECT replace('yabadoo', 'bad', '') AS "yaoo"
--# describe
select split_part('','@',1) AS "empty string"
--# describe
select split_part('','@',-1) AS "empty string"
--# describe
select split_part('joeuser@mydatabase','',1) AS "joeuser@mydatabase"
--# describe
select split_part('joeuser@mydatabase','',2) AS "empty string"
--# describe
select split_part('joeuser@mydatabase','',-1) AS "joeuser@mydatabase"
--# describe
select split_part('joeuser@mydatabase','',-2) AS "empty string"
--# describe
select split_part('joeuser@mydatabase','@',0) AS "an error"
--# describe
select split_part('joeuser@mydatabase','@@',1) AS "joeuser@mydatabase"
--# describe
select split_part('joeuser@mydatabase','@@',2) AS "empty string"
--# describe
select split_part('joeuser@mydatabase','@',1) AS "joeuser"
--# describe
select split_part('joeuser@mydatabase','@',2) AS "mydatabase"
--# describe
select split_part('joeuser@mydatabase','@',3) AS "empty string"
--# describe
select split_part('@joeuser@mydatabase@','@',2) AS "joeuser"
--# describe
select split_part('joeuser@mydatabase','@',-1) AS "mydatabase"
--# describe
select split_part('joeuser@mydatabase','@',-2) AS "joeuser"
--# describe
select split_part('joeuser@mydatabase','@',-3) AS "empty string"
--# describe
select split_part('@joeuser@mydatabase@','@',-2) AS "mydatabase"
--# describe
select to_bin(-1234) AS "11111111111111111111101100101110"
--# describe
select to_bin(-1234::bigint)
--# describe
select to_bin(256*256*256 - 1) AS "111111111111111111111111"
--# describe
select to_bin(256::bigint*256::bigint*256::bigint*256::bigint - 1) AS "11111111111111111111111111111111"
--# describe
select to_oct(-1234) AS "37777775456"
--# describe
select to_oct(-1234::bigint) AS "1777777777777777775456"
--# describe
select to_oct(256*256*256 - 1) AS "77777777"
--# describe
select to_oct(256::bigint*256::bigint*256::bigint*256::bigint - 1) AS "37777777777"
--# describe
select to_hex(-1234) AS "fffffb2e"
--# describe
select to_hex(-1234::bigint) AS "fffffffffffffb2e"
--# describe
select to_hex(256*256*256 - 1) AS "ffffff"
--# describe
select to_hex(256::bigint*256::bigint*256::bigint*256::bigint - 1) AS "ffffffff"
--# describe
SELECT sha224('')
--# describe
SELECT sha224('The quick brown fox jumps over the lazy dog.')
--# describe
SELECT sha256('')
--# describe
SELECT sha256('The quick brown fox jumps over the lazy dog.')
--# describe
SELECT sha384('')
--# describe
SELECT sha384('The quick brown fox jumps over the lazy dog.')
--# describe
SELECT sha512('')
--# describe
SELECT sha512('The quick brown fox jumps over the lazy dog.')
--# describe
SELECT encode('\x1234567890abcdef00', 'hex')
--# describe
SELECT decode('1234567890abcdef00', 'hex')
--# describe
SELECT encode(('\x' || repeat('1234567890abcdef0001', 7))::bytea, 'base64')
--# describe
SELECT decode(encode(('\x' || repeat('1234567890abcdef0001', 7))::bytea,
                     'base64'), 'base64')
--# describe
SELECT encode('\x1234567890abcdef00', 'escape')
--# describe
SELECT decode(encode('\x1234567890abcdef00', 'escape'), 'escape')
--# describe
SELECT get_bit('\x1234567890abcdef00'::bytea, 43)
--# describe
SELECT get_bit('\x1234567890abcdef00'::bytea, 99)
--# describe
SELECT set_bit('\x1234567890abcdef00'::bytea, 43, 0)
--# describe
SELECT set_bit('\x1234567890abcdef00'::bytea, 99, 0)
--# describe
SELECT get_byte('\x1234567890abcdef00'::bytea, 3)
--# describe
SELECT get_byte('\x1234567890abcdef00'::bytea, 99)
--# describe
SELECT set_byte('\x1234567890abcdef00'::bytea, 7, 11)
--# describe
SELECT set_byte('\x1234567890abcdef00'::bytea, 99, 11)
--# describe
select 'a\\bcd' as f1, 'a\\b\'cd' as f2, 'a\\b\'''cd' as f3, 'abcd\\'   as f4, 'ab\\\'cd' as f5, '\\\\' as f6
--# describe
select 'a\\bcd' as f1, 'a\\b\'cd' as f2, 'a\\b\'''cd' as f3, 'abcd\\'   as f4, 'ab\\\'cd' as f5, '\\\\' as f6
--# describe
SELECT initcap('hi THOMAS')
--# describe
SELECT lpad('hi', 5, 'xy')
--# describe
SELECT lpad('hi', 5)
--# describe
SELECT lpad('hi', -5, 'xy')
--# describe
SELECT lpad('hello', 2)
--# describe
SELECT lpad('hi', 5, '')
--# describe
SELECT rpad('hi', 5, 'xy')
--# describe
SELECT rpad('hi', 5)
--# describe
SELECT rpad('hi', -5, 'xy')
--# describe
SELECT rpad('hello', 2)
--# describe
SELECT rpad('hi', 5, '')
--# describe
SELECT ltrim('zzzytrim', 'xyz')
--# describe
SELECT translate('', '14', 'ax')
--# describe
SELECT translate('12345', '14', 'ax')
--# describe
SELECT translate('12345', '134', 'a')
--# describe
SELECT ascii('x')
--# describe
SELECT ascii('')
--# describe
SELECT chr(65)
--# describe
SELECT chr(0)
--# describe
SELECT repeat('Pg', 4)
--# describe
SELECT repeat('Pg', -4)
--# describe
SELECT SUBSTRING('1234567890'::bytea FROM 3) "34567890"
--# describe
SELECT SUBSTRING('1234567890'::bytea FROM 4 FOR 3) AS "456"
--# describe
SELECT SUBSTRING('string'::bytea FROM 2 FOR 2147483646) AS "tring"
--# describe
SELECT SUBSTRING('string'::bytea FROM -10 FOR 2147483646) AS "string"
--# describe
SELECT SUBSTRING('string'::bytea FROM -10 FOR -2147483646) AS "error"
--# describe
SELECT trim(E'\\000'::bytea from E'\\000Tom\\000'::bytea)
--# describe
SELECT trim(leading E'\\000'::bytea from E'\\000Tom\\000'::bytea)
--# describe
SELECT trim(trailing E'\\000'::bytea from E'\\000Tom\\000'::bytea)
--# describe
SELECT btrim(E'\\000trim\\000'::bytea, E'\\000'::bytea)
--# describe
SELECT btrim(''::bytea, E'\\000'::bytea)
--# describe
SELECT btrim(E'\\000trim\\000'::bytea, ''::bytea)
--# describe
SELECT encode(overlay(E'Th\\000omas'::bytea placing E'Th\\001omas'::bytea from 2),'escape')
--# describe
SELECT encode(overlay(E'Th\\000omas'::bytea placing E'\\002\\003'::bytea from 8),'escape')
--# describe
SELECT encode(overlay(E'Th\\000omas'::bytea placing E'\\002\\003'::bytea from 5 for 3),'escape')
--# describe
SELECT bit_count('\x1234567890'::bytea)
--# describe
SELECT unistr('\0064at\+0000610')
--# describe
SELECT unistr('d\u0061t\U000000610')
--# describe
SELECT unistr('a\\b')
--# describe
SELECT unistr('wrong: \db99')
--# describe
SELECT unistr('wrong: \db99\0061')
--# describe
SELECT unistr('wrong: \+00db99\+000061')
--# describe
SELECT unistr('wrong: \+2FFFFF')
--# describe
SELECT unistr('wrong: \udb99\u0061')
--# describe
SELECT unistr('wrong: \U0000db99\U00000061')
--# describe
SELECT unistr('wrong: \U002FFFFF')
--# describe
SELECT unistr('wrong: \xyz')

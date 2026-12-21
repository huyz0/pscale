-- Ported from PostgreSQL 17 src/test/regress/sql/insert.sql (PostgreSQL
-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then
-- each query statement, described; 153 left out that use a psql
-- variable (0) or fail in Postgres only for an object of the suite
-- not ported.
CREATE TABLE CHAR_TBL(f1 char(4));
CREATE TABLE FLOAT8_TBL(f1 float8);
CREATE TABLE INT2_TBL(f1 int2);
CREATE TABLE INT4_TBL(f1 int4);
CREATE TABLE INT8_TBL(q1 int8, q2 int8);
CREATE TABLE TEXT_TBL (f1 text);
CREATE TABLE VARCHAR_TBL(f1 varchar(4));
create table inserttest (col1 int4, col2 int4 NOT NULL, col3 text default 'testing');
create table inserttest2 (f1 bigint, f2 text);
create table mlparted1 (b int not null, a int not null) partition by range ((b+0));
create table mlparted2 (b int not null, a int not null);
create table mlparted5a (a int not null, c text, b int not null);
create table mlparted5_b (d int, b int, c text, a int);
create table inserttest3 (f1 text default 'foo', f2 text default 'bar', f3 int);
create table donothingbrtrig_test1 (b text, a int);
create table donothingbrtrig_test2 (c text, b text, a int);
create table returningwrtest2 (b text, c int, a int);
--# describe
insert into inserttest (col1, col2, col3) values (DEFAULT, DEFAULT, DEFAULT)
--# describe
insert into inserttest (col2, col3) values (3, DEFAULT)
--# describe
insert into inserttest (col1, col2, col3) values (DEFAULT, 5, DEFAULT)
--# describe
insert into inserttest values (DEFAULT, 5, 'test')
--# describe
insert into inserttest values (DEFAULT, 7)
--# describe
select * from inserttest
--# describe
insert into inserttest (col1, col2, col3) values (DEFAULT, DEFAULT)
--# describe
insert into inserttest (col1, col2, col3) values (1, 2)
--# describe
insert into inserttest (col1) values (1, 2)
--# describe
insert into inserttest (col1) values (DEFAULT, DEFAULT)
--# describe
select * from inserttest
--# describe
insert into inserttest values(10, 20, '40'), (-1, 2, DEFAULT),
    ((select 2), (select i from (values(3)) as foo (i)), 'values are fun!')
--# describe
select * from inserttest
--# describe
insert into inserttest values(30, 50, repeat('x', 10000))
--# describe
select col1, col2, char_length(col3) from inserttest
--# describe
insert into inserttest (f2[1], f2[2]) values (1,2)
--# describe
insert into inserttest (f2[1], f2[2]) values (3,4), (5,6)
--# describe
insert into inserttest (f2[1], f2[2]) select 7,8
--# describe
insert into inserttest (f2[1], f2[2]) values (1,default)
--# describe
insert into inserttest (f2[(select 1)], f2[(1 IS NOT NULL)::int + 1]) values (9,10), (11,12) RETURNING f2
--# describe
insert into inserttest (f3.if1, f3.if2) values (1,array['foo'])
--# describe
insert into inserttest (f3.if1, f3.if2) values (1,'{foo}'), (2,'{bar}')
--# describe
insert into inserttest (f3.if1, f3.if2) select 3, '{baz,quux}'
--# describe
insert into inserttest (f3.if1, f3.if2) values (1,default)
--# describe
insert into inserttest (f3.if2[1], f3.if2[2]) values ('foo', 'bar')
--# describe
insert into inserttest (f3.if2[1], f3.if2[2]) values ('foo', 'bar'), ('baz', 'quux')
--# describe
insert into inserttest (f3.if2[1], f3.if2[2]) select 'bear', 'beer'
--# describe
insert into inserttest (f4[1].if2[1], f4[1].if2[2]) values ('foo', 'bar')
--# describe
insert into inserttest (f4[1].if2[1], f4[1].if2[2]) values ('foo', 'bar'), ('baz', 'quux')
--# describe
insert into inserttest (f4[1].if2[1], f4[1].if2[2]) select 'bear', 'beer'
--# describe
select * from inserttest
--# describe
insert into mlparted1 (a, b) values (2, 3)

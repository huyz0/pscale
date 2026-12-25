# Postgres's timeouts.spec with a lock in place of the read, which takes none on a table here.

setup
{
 CREATE TABLE accounts (accountid text PRIMARY KEY, balance numeric not null);
 INSERT INTO accounts VALUES ('checking', 600), ('savings', 600);
}

teardown
{
 DROP TABLE accounts;
}

session s1
setup		{ BEGIN ISOLATION LEVEL READ COMMITTED; }
step lktbl	{ LOCK TABLE accounts IN ACCESS SHARE MODE; }
step wrtbl	{ UPDATE accounts SET balance = balance + 100; }
teardown	{ ABORT; }

session s2
setup		{ BEGIN ISOLATION LEVEL READ COMMITTED; }
step sto	{ SET statement_timeout = '10ms'; }
step lto	{ SET lock_timeout = '10ms'; }
step lsto	{ SET lock_timeout = '10ms'; SET statement_timeout = '10s'; }
step slto	{ SET lock_timeout = '10s'; SET statement_timeout = '10ms'; }
step locktbl	{ LOCK TABLE accounts; }
step update	{ DELETE FROM accounts WHERE accountid = 'checking'; }
teardown	{ ABORT; }

permutation lktbl sto locktbl(*)
permutation lktbl lto locktbl(*)
permutation lktbl lsto locktbl(*)
permutation lktbl slto locktbl(*)
permutation wrtbl sto locktbl(*)
permutation wrtbl lto locktbl(*)
permutation wrtbl sto update(*)
permutation wrtbl lto update(*)
permutation wrtbl lsto update(*)
permutation wrtbl slto update(*)

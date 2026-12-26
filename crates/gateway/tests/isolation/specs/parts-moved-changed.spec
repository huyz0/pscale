# partition-key-update-4.spec of Postgres, over a table that is divided by a hash and without its triggers: a row that
# goes to another partition has the changes of the transaction that was waited for.

setup
{
  CREATE TABLE foo (a int, b text) PARTITION BY HASH (a);
  CREATE TABLE foo1 PARTITION OF foo FOR VALUES WITH (MODULUS 2, REMAINDER 0);
  CREATE TABLE foo2 PARTITION OF foo FOR VALUES WITH (MODULUS 2, REMAINDER 1);
  INSERT INTO foo VALUES (2, 'ABC');
}

teardown
{
  DROP TABLE foo;
}

session s1
step s1b	{ BEGIN ISOLATION LEVEL READ COMMITTED; }
step s1u	{ UPDATE foo SET a = a + 1, b = b || ' update1' WHERE b like '%ABC%'; }
step s1s	{ SELECT tableoid::regclass, * FROM foo ORDER BY a; }
step s1c	{ COMMIT; }

session s2
step s2b	{ BEGIN ISOLATION LEVEL READ COMMITTED; }
step s2u1	{ UPDATE foo SET b = b || ' update2' WHERE a = 2; }
step s2u2	{ UPDATE foo SET b = 'EFG' WHERE a = 2; }
step s2u3	{ UPDATE foo SET a = a + 1 WHERE a = 2; }
step s2c	{ COMMIT; }

permutation s1b s2b s2u1 s1u s2c s1c s1s
permutation s1b s2b s2u2 s1u s2c s1c s1s
permutation s1b s2b s2u3 s1u s2c s1c s1s

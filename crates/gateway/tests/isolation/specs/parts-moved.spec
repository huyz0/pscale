# partition-key-update-1.spec of Postgres, over tables that are divided by a hash and without its triggers: who waited
# to change a row that has gone to another partition gets an error.

setup
{
  CREATE TABLE foo (a int, b text) PARTITION BY HASH (a);
  CREATE TABLE foo1 PARTITION OF foo FOR VALUES WITH (MODULUS 2, REMAINDER 0);
  CREATE TABLE foo2 PARTITION OF foo FOR VALUES WITH (MODULUS 2, REMAINDER 1);
  INSERT INTO foo VALUES (1, 'ABC');

  CREATE TABLE par (a int, b text) PARTITION BY HASH (a);
  CREATE TABLE par1 PARTITION OF par FOR VALUES WITH (MODULUS 2, REMAINDER 0);
  CREATE TABLE par2 PARTITION OF par FOR VALUES WITH (MODULUS 2, REMAINDER 1);
  INSERT INTO par VALUES (1, 'ABC');
  CREATE UNIQUE INDEX par1_a_unique ON par1 (a);
  CREATE UNIQUE INDEX par2_a_unique ON par2 (a);
}

teardown
{
  DROP TABLE foo;
  DROP TABLE par;
}

session s1
step s1b	{ BEGIN ISOLATION LEVEL READ COMMITTED; }
step s1u	{ UPDATE foo SET a=3 WHERE a=1; }
step s1u3pc	{ UPDATE par SET a=3 WHERE a=1; }
step s1u3npc	{ UPDATE par SET b='XYZ' WHERE a=1; }
step s1c	{ COMMIT; }
step s1r	{ ROLLBACK; }

session s2
step s2b	{ BEGIN ISOLATION LEVEL READ COMMITTED; }
step s2rr	{ BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT count(*) FROM foo; }
step s2u	{ UPDATE foo SET b='EFG' WHERE a=1; }
step s2up	{ UPDATE foo SET b='EFG' WHERE b='ABC'; }
step s2i	{ SELECT * FROM par WHERE a=1 FOR KEY SHARE; }
step s2l	{ SELECT * FROM foo WHERE a=1 FOR UPDATE; }
step s2k	{ SELECT * FROM foo WHERE a=1 FOR UPDATE SKIP LOCKED; }
step s2n	{ SELECT * FROM foo WHERE a=1 FOR UPDATE NOWAIT; }
step s2d	{ DELETE FROM foo WHERE a=1; }
step s2c	{ COMMIT; }
step s2s	{ SELECT tableoid::regclass, * FROM foo; }

permutation s1b s2b s1u s1c s2d s2c s2s
permutation s1b s2b s1u s2d s1c s2c s2s
permutation s1b s2b s1u s2d s1r s2c s2s
permutation s1b s2b s1u s2u s1c s2c s2s
permutation s1b s2b s1u s2up s1c s2c s2s
permutation s1b s2b s1u s2l s1c s2c s2s
permutation s1b s2b s1u s2k s1c s2c s2s
permutation s1b s2b s1u s2n s1c s2c s2s
permutation s1b s2rr s1u s2u s1c s2c s2s
permutation s1b s2rr s1u s1c s2l s2c s2s
permutation s1b s2b s2d s1u s2c s1c s2s

# The moved row itself.
permutation s1b s2b s1u3pc s2i s1c s2c
permutation s1b s2b s1u3pc s2i s1r s2c
# A change within the partition and then the move.
permutation s1b s2b s1u3npc s1u3pc s2i s1c s2c
permutation s1b s2b s1u3npc s1u3pc s2i s1r s2c

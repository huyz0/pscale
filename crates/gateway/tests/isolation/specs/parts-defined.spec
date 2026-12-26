# Definitions of a table that is divided wait for who writes one of its partitions, and the writers of any partition
# for the definition.

setup
{
  CREATE TABLE hk (k int PRIMARY KEY);
  INSERT INTO hk VALUES (1), (3);
  CREATE TABLE foo (a int, b text) PARTITION BY HASH (a);
  CREATE TABLE foo1 PARTITION OF foo FOR VALUES WITH (MODULUS 2, REMAINDER 0);
  CREATE TABLE foo2 PARTITION OF foo FOR VALUES WITH (MODULUS 2, REMAINDER 1);
  INSERT INTO foo VALUES (1, 'one'), (3, 'two');
}

teardown
{
  DROP TABLE foo;
  DROP TABLE hk;
}

session s1
step s1b	{ BEGIN; }
step s1w	{ INSERT INTO foo VALUES (1, 'more'); }
step s1w1	{ INSERT INTO foo1 (a) SELECT a FROM foo1; }
step s1o	{ INSERT INTO foo VALUES (3, 'more'); }
step s1c	{ COMMIT; }

session s2
step s2b	{ BEGIN; }
step s2i	{ CREATE INDEX ON foo (b); }
step s2a	{ ALTER TABLE foo ADD COLUMN c int DEFAULT 7; }
step s2k	{ ALTER TABLE foo ADD CHECK (b <> 'more'); }
step s2f	{ ALTER TABLE foo ADD FOREIGN KEY (a) REFERENCES hk; }
step s2t	{ TRUNCATE foo; }
step s2d	{ DROP TABLE foo1; }
step s2c	{ COMMIT; }

session s3
step s3s	{ SELECT * FROM foo ORDER BY a, b; }

permutation s1b s1w s2i s1o s1c s3s
permutation s1b s1w s2a s1o s1c s3s
permutation s1b s1w s2k s1c s3s
permutation s1b s1w1 s2f s1c s3s
permutation s1b s1o s2t s1c s3s
permutation s1b s1w s2d s1c s3s
permutation s2b s2i s1w s2c s3s
permutation s2b s2a s1o s2c s3s
permutation s2b s2t s1w s2c s3s
permutation s2b s2d s1w1 s2c s3s

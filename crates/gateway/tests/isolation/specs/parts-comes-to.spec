# A writer in one partition comes to another while a definition of the whole table waits for it: it goes on, and
# the definition after it.

setup
{
  CREATE TABLE p (a int PRIMARY KEY, b text) PARTITION BY HASH (a);
  CREATE TABLE p0 PARTITION OF p FOR VALUES WITH (MODULUS 3, REMAINDER 0);
  CREATE TABLE p1 PARTITION OF p FOR VALUES WITH (MODULUS 3, REMAINDER 1);
  CREATE TABLE p2 PARTITION OF p FOR VALUES WITH (MODULUS 3, REMAINDER 2);
  INSERT INTO p SELECT i, 'old' FROM generate_series(1, 9) i;
}

teardown
{
  DROP TABLE p;
}

session s1
step b1 { BEGIN; }
step i1 { CREATE INDEX p_b ON p (b); }
step t1 { TRUNCATE p; }
step a1 { ALTER TABLE p ADD CONSTRAINT c CHECK (a < 100); }
step c1 { COMMIT; }

session s2
step b2 { BEGIN; }
step y2 { INSERT INTO p SELECT i, 'two' FROM generate_series(20, 60) i WHERE satisfies_hash_partition('p'::regclass, 3, 2, i); }
step z2 { INSERT INTO p SELECT i, 'one' FROM generate_series(20, 60) i WHERE satisfies_hash_partition('p'::regclass, 3, 1, i); }
step x2 { INSERT INTO p SELECT i, 'nil' FROM generate_series(20, 60) i WHERE satisfies_hash_partition('p'::regclass, 3, 0, i); }
step c2 { COMMIT; }
step r2 { ROLLBACK; }

session s3
setup { SET enable_seqscan = off; }
step s3 { SELECT b, count(*), min(a), max(a) FROM p WHERE b > '' GROUP BY b ORDER BY b; }

permutation b2 y2 i1 x2 z2 c2 s3
permutation b2 z2 i1 y2 x2 c2 s3
permutation b2 x2 i1 y2 z2 r2 s3
permutation b2 z2 t1 x2 y2 c2 s3
permutation b2 y2 a1 z2 x2 c2 s3
permutation b1 i1 b2 y2 c1 z2 x2 c2 s3
permutation b1 t1 b2 z2 c1 x2 c2 s3

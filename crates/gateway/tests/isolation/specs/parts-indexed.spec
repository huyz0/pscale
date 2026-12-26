# A definition of one partition alone, and rows for the parent that nobody knows to go there before they come: they
# wait for it, and are written as it says.

setup
{
  CREATE TABLE p (a int PRIMARY KEY, b text) PARTITION BY HASH (a);
  CREATE TABLE p0 PARTITION OF p FOR VALUES WITH (MODULUS 2, REMAINDER 0);
  CREATE TABLE p1 PARTITION OF p FOR VALUES WITH (MODULUS 2, REMAINDER 1);
  INSERT INTO p SELECT i, 'old' FROM generate_series(1, 6) i;
}

teardown
{
  DROP TABLE p;
}

session s1
step b1 { BEGIN; }
step i1 { CREATE INDEX p0_b ON p0 (b); }
step u1 { CREATE UNIQUE INDEX p0_u ON p0 (b, a); }
step t1 { TRUNCATE p0; }
step c1 { COMMIT; }
step r1 { ROLLBACK; }
step o1 { CREATE INDEX p0_o ON p0 (a); }

session s2
step n2 { INSERT INTO p SELECT i, 'new' FROM generate_series(12, 12) i RETURNING a, b; }
step k2 { INSERT INTO p VALUES (12, 'new') RETURNING a, b; }
step w2 { UPDATE p SET b = 'set' WHERE b = 'old' AND a IN (1, 2, 12) RETURNING a, b; }
step x2 { BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT count(*) FROM p; }
step c2 { COMMIT; }

session s3
setup { SET enable_seqscan = off; }
step s3 { SELECT a, b FROM p0 WHERE b IN ('old', 'new', 'set') ORDER BY b, a; }
step a3 { SELECT a, b FROM p ORDER BY a; }

permutation b1 i1 n2 c1 s3 a3
permutation b1 i1 n2 r1 s3 a3
permutation b1 i1 k2 c1 s3 a3
permutation b1 u1 n2 c1 s3 a3
permutation b1 u1 w2 c1 s3 a3
permutation b1 t1 n2 c1 s3 a3
permutation x2 b1 i1 n2 c1 c2 s3 a3
permutation x2 b1 i1 c1 n2 c2 s3 a3
permutation x2 o1 b1 i1 n2 c1 c2 s3 a3
permutation x2 o1 n2 b1 i1 c2 c1 s3 a3

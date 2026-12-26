# A partition is attached and detached while others write the table and the partition, and while a snapshot from
# before looks at both.

setup
{
  CREATE TABLE p (a int PRIMARY KEY, b text) PARTITION BY HASH (a);
  CREATE TABLE p0 PARTITION OF p FOR VALUES WITH (MODULUS 2, REMAINDER 0);
  CREATE TABLE p1 (a int PRIMARY KEY, b text);
  INSERT INTO p SELECT i, 'old' FROM generate_series(1, 9) i WHERE satisfies_hash_partition('p'::regclass, 2, 0, i);
  INSERT INTO p1 SELECT i, 'old' FROM generate_series(1, 9) i WHERE satisfies_hash_partition('p'::regclass, 2, 1, i);
}

teardown
{
  DROP TABLE IF EXISTS p, p0, p1;
}

session s1
step b1 { BEGIN; }
step a1 { ALTER TABLE p ATTACH PARTITION p1 FOR VALUES WITH (MODULUS 2, REMAINDER 1); }
step d1 { ALTER TABLE p DETACH PARTITION p0; }
step c1 { COMMIT; }
step r1 { ROLLBACK; }

session s2
step b2 { BEGIN; }
step bs2 { BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT 1; }
step w2 { INSERT INTO p1 SELECT i, 'two' FROM generate_series(20, 30) i WHERE satisfies_hash_partition('p'::regclass, 2, 1, i); }
step wrong2 { INSERT INTO p1 SELECT i, 'two' FROM generate_series(20, 30) i WHERE satisfies_hash_partition('p'::regclass, 2, 0, i); }
step o2 { INSERT INTO p SELECT i, 'two' FROM generate_series(20, 30) i WHERE satisfies_hash_partition('p'::regclass, 2, 0, i); }
step all2 { INSERT INTO p SELECT i, 'all' FROM generate_series(40, 50) i; }
step r2 { SELECT b, count(*), sum(a) FROM p GROUP BY b ORDER BY b; }
step q2 { SELECT b, count(*), sum(a) FROM p1 GROUP BY b ORDER BY b; }
step z2 { SELECT b, count(*), sum(a) FROM p0 GROUP BY b ORDER BY b; }
step c2 { COMMIT; }

session s3
step s3 { SELECT tableoid::regclass, b, count(*), sum(a) FROM p GROUP BY 1, 2 ORDER BY 1, 2; }

permutation b2 w2 a1 c2 s3
permutation b2 w2 a1 o2 c2 s3
permutation b1 a1 o2 c1 s3
permutation b2 o2 a1 c2 s3
permutation b2 wrong2 a1 c2 s3
permutation b1 a1 w2 c1 s3
permutation b1 a1 wrong2 c1 s3
permutation b1 a1 all2 r1 s3
permutation b2 o2 d1 c2 s3
permutation b1 d1 o2 c1 s3
permutation b1 d1 o2 r1 s3
permutation bs2 a1 r2 q2 c2 s3
permutation bs2 d1 r2 z2 c2 s3

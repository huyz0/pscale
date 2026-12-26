# Readers and writers beside a REFRESH MATERIALIZED VIEW CONCURRENTLY that only adds rows.

setup
{
  CREATE TABLE few (id int PRIMARY KEY, n int);
  CREATE MATERIALIZED VIEW firsts AS SELECT id, n FROM few;
  CREATE UNIQUE INDEX ON firsts (id);
  INSERT INTO few VALUES (1, 1), (2, 2);
}

teardown
{
  DROP MATERIALIZED VIEW firsts;
  DROP TABLE few;
}

session s1
step s1_serial   { BEGIN ISOLATION LEVEL SERIALIZABLE; }
step s1_refresh  { REFRESH MATERIALIZED VIEW CONCURRENTLY firsts; }
step s1_commit   { COMMIT; }

session s2
step s2_serial   { BEGIN ISOLATION LEVEL SERIALIZABLE; }
step s2_read     { SELECT sum(n), count(*) FROM firsts; }
step s2_one      { SELECT n FROM firsts WHERE id = 1; }
step s2_write    { INSERT INTO few VALUES (3, 3); }
step s2_commit   { COMMIT; }

session s3
step s3_read     { SELECT sum(n), count(*) FROM firsts; }

# What one read and the other wrote, whichever came first.
permutation "s1_serial" "s2_serial" "s1_refresh" "s2_read" "s2_write" "s1_commit" "s2_commit" "s3_read"
permutation "s1_serial" "s2_serial" "s1_refresh" "s2_one" "s2_write" "s2_commit" "s1_commit" "s3_read"
permutation "s1_serial" "s2_serial" "s2_read" "s1_refresh" "s2_write" "s1_commit" "s2_commit" "s3_read"
permutation "s1_serial" "s2_serial" "s2_one" "s2_write" "s1_refresh" "s2_commit" "s1_commit" "s3_read"
permutation "s1_serial" "s2_serial" "s1_refresh" "s2_read" "s1_commit" "s2_write" "s2_commit" "s3_read"
permutation "s1_serial" "s2_serial" "s1_refresh" "s1_commit" "s2_read" "s2_write" "s2_commit" "s3_read"

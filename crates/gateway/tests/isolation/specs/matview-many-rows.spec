# Readers, writers and a second refresh beside REFRESH MATERIALIZED VIEW CONCURRENTLY, of more rows than
# are deleted one by one.

setup
{
  CREATE TABLE many (id int PRIMARY KEY, n int);
  INSERT INTO many SELECT g, 0 FROM generate_series(1, 3000) g;
  CREATE MATERIALIZED VIEW sums AS SELECT id, n FROM many;
  CREATE UNIQUE INDEX ON sums (id);
  UPDATE many SET n = 1;
}

teardown
{
  DROP MATERIALIZED VIEW sums;
  DROP TABLE many;
}

session s1
step s1_begin    { BEGIN; }
step s1_serial   { BEGIN ISOLATION LEVEL SERIALIZABLE; }
step s1_refresh  { REFRESH MATERIALIZED VIEW CONCURRENTLY sums; }
step s1_commit   { COMMIT; }
step s1_rollback { ROLLBACK; }

session s2
step s2_begin    { BEGIN; }
step s2_serial   { BEGIN ISOLATION LEVEL SERIALIZABLE; }
step s2_read     { SELECT sum(n), count(*) FROM sums; }
step s2_one      { SELECT n FROM sums WHERE id = 7; }
step s2_write    { UPDATE many SET n = 2 WHERE id = 7; }
step s2_refresh  { REFRESH MATERIALIZED VIEW CONCURRENTLY sums; }
step s2_commit   { COMMIT; }

# Nobody who reads waits, and they see the rows of before until it commits.
permutation "s1_begin" "s1_refresh" "s2_read" "s2_one" "s1_commit" "s2_read" "s2_one"
permutation "s1_begin" "s1_refresh" "s2_read" "s1_rollback" "s2_read" "s2_one"
permutation "s1_begin" "s1_refresh" "s2_write" "s1_commit" "s2_read" "s2_refresh" "s2_read"
# A second waits.
permutation "s1_begin" "s1_refresh" "s2_refresh" "s1_commit" "s2_read"
permutation "s1_begin" "s1_refresh" "s2_refresh" "s1_rollback" "s2_read"
# What one read and the other wrote, both ways round.
permutation "s1_serial" "s2_serial" "s2_read" "s2_write" "s1_refresh" "s1_commit" "s2_commit"
permutation "s1_serial" "s2_serial" "s2_read" "s1_refresh" "s2_write" "s1_commit" "s2_commit"
permutation "s1_serial" "s2_serial" "s2_one" "s1_refresh" "s2_write" "s1_commit" "s2_commit"

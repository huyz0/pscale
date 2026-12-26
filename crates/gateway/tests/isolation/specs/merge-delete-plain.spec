# merge-delete.spec of Postgres 17.12 without its partitioned tables, and its rows read in order.
# MERGE DELETE
#
# This test looks at the interactions involving concurrent deletes
# comparing the behavior of MERGE, DELETE and UPDATE

setup
{
  CREATE TABLE target (key int primary key, val text);
  INSERT INTO target VALUES (1, 'setup1');
}

teardown
{
  DROP TABLE target;
}

session "s1"
setup
{
  BEGIN ISOLATION LEVEL READ COMMITTED;
}
step "delete" { DELETE FROM target t WHERE t.key = 1; }
step "update" { UPDATE target t SET val = t.val || ' update1' WHERE t.key = 1; }
step "c1" { COMMIT; }

session "s2"
setup
{
  BEGIN ISOLATION LEVEL READ COMMITTED;
}
step "update2" { UPDATE target t SET val = t.val || ' updated by update2' WHERE t.key = 1; }
step "merge2" { MERGE INTO target t USING (SELECT 1 as key, 'merge2' as val) s ON s.key = t.key WHEN NOT MATCHED THEN INSERT VALUES (s.key, s.val) WHEN MATCHED THEN UPDATE set key = t.key + 1, val = t.val || ' updated by ' || s.val; }
step "merge_delete2" { MERGE INTO target t USING (SELECT 1 as key, 'merge_delete2' as val) s ON s.key = t.key WHEN NOT MATCHED THEN INSERT VALUES (s.key, s.val) WHEN MATCHED THEN DELETE; }
step "merge_wnmbs_src2" {
  MERGE INTO target t
    USING (SELECT 2 AS key, 'merge2' AS val) s ON t.key = s.key
    WHEN MATCHED THEN UPDATE SET key = t.key + 1, val = t.val || ' match updated by ' || s.val
    WHEN NOT MATCHED BY SOURCE THEN UPDATE SET key = t.key + 1, val = t.val || ' not matched by source'
    WHEN NOT MATCHED THEN INSERT VALUES (s.key, s.val)
    RETURNING merge_action(), t.*;
}
step "select2" { SELECT * FROM target ORDER BY key; }
step "c2" { COMMIT; }

# Basic effects
permutation "delete" "c1" "select2" "c2"

# One after the other, no concurrency
permutation "delete" "c1" "update2" "select2" "c2"
permutation "delete" "c1" "merge2" "select2" "c2"
permutation "delete" "c1" "merge_delete2" "select2" "c2"

# Now with concurrency
permutation "delete" "update2" "c1" "select2" "c2"
permutation "delete" "merge2" "c1" "select2" "c2"
permutation "delete" "merge_delete2" "c1" "select2" "c2"

# Concurrent DELETE vs MERGE ... WHEN NOT MATCHED BY SOURCE
permutation "delete" "merge_wnmbs_src2" "c1" "select2" "c2"

# Concurrent UPDATE then DELETE vs MERGE ... WHEN NOT MATCHED BY SOURCE
permutation "update" "delete" "merge_wnmbs_src2" "c1" "select2" "c2"

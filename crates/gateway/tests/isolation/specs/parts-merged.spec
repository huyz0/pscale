# merge-update.spec and merge-match-recheck.spec of Postgres where they are about partitions, over a table that is divided
# by a hash: a MERGE that waited for a row which has gone to another partition fails.

setup
{
  CREATE TABLE pa_target (key integer, val text) PARTITION BY HASH (key);
  CREATE TABLE part1 PARTITION OF pa_target FOR VALUES WITH (MODULUS 2, REMAINDER 0);
  CREATE TABLE part2 (key integer, val text);
  ALTER TABLE pa_target ATTACH PARTITION part2 FOR VALUES WITH (MODULUS 2, REMAINDER 1);
  INSERT INTO pa_target VALUES (1, 'initial');
  INSERT INTO pa_target VALUES (2, 'initial');
}

teardown
{
  DROP TABLE pa_target;
}

session "s1"
setup
{
  BEGIN ISOLATION LEVEL READ COMMITTED;
}
step "pa_merge1"
{
  MERGE INTO pa_target t
  USING (SELECT 1 as key, 'pa_merge1' as val) s
  ON s.key = t.key
  WHEN NOT MATCHED THEN
	INSERT VALUES (s.key, s.val)
  WHEN MATCHED THEN
    UPDATE set val = t.val || ' updated by ' || s.val;
}
step "pa_merge2"
{
  MERGE INTO pa_target t
  USING (SELECT 1 as key, 'pa_merge2' as val) s
  ON s.key = t.key
  WHEN NOT MATCHED THEN
	INSERT VALUES (s.key, s.val)
  WHEN MATCHED THEN
    UPDATE set key = t.key + 2, val = t.val || ' updated by ' || s.val;
}
step "pa_merge3"
{
  MERGE INTO pa_target t
  USING (SELECT 1 as key, 'pa_merge2' as val) s
  ON s.key = t.key
  WHEN NOT MATCHED THEN
	INSERT VALUES (s.key, s.val)
  WHEN MATCHED THEN
    UPDATE set val = 'prefix ' || t.val;
}
step "pa_update" { UPDATE pa_target SET val = val || ' updated by pa_update' WHERE key = 1; }
step "pa_move" { UPDATE pa_target SET key = 3 WHERE key = 1; }
step "pa_delete" { DELETE FROM pa_target WHERE key = 1; }
step "pa_insert" { INSERT INTO pa_target VALUES (5, 'new'); }
step "c1" { COMMIT; }
step "a1" { ABORT; }

session "s2"
setup
{
  BEGIN ISOLATION LEVEL READ COMMITTED;
}
step "pa_merge2a"
{
  WITH m AS (MERGE INTO pa_target t
  USING (SELECT 1 as key, 'pa_merge2a' as val) s
  ON s.key = t.key
  WHEN NOT MATCHED THEN
	INSERT VALUES (s.key, s.val)
  WHEN MATCHED THEN
	UPDATE set key = t.key + 2, val = t.val || ' updated by ' || s.val
  WHEN NOT MATCHED BY SOURCE THEN
	UPDATE set key = t.key + 2, val = t.val || ' source not matched by pa_merge2a'
  RETURNING merge_action(), t.*)
  SELECT * FROM m ORDER BY key;
}
step "pa_merge2b_when"
{
  MERGE INTO pa_target t
  USING (SELECT 1 as key, 'pa_merge2b_when' as val) s
  ON s.key = t.key
  WHEN NOT MATCHED THEN
	INSERT VALUES (s.key, s.val)
  WHEN MATCHED AND t.val like 'initial%' THEN
	UPDATE set key = t.key + 2, val = t.val || ' updated by ' || s.val;
}
step "pa_merge2c_dup"
{
  MERGE INTO pa_target t
  USING (VALUES (1), (1)) v(a)
  ON t.key = v.a
  WHEN MATCHED THEN
	UPDATE set val = t.val || ' updated by pa_merge2c_dup';  -- should fail
}
step "pa_merge2d"
{
  MERGE INTO pa_target t
  USING (VALUES (1), (5)) s (key)
  ON s.key = t.key
  WHEN MATCHED AND t.val = 'initial' THEN
	DELETE
  WHEN MATCHED THEN
	UPDATE SET val = t.val || ' and kept'
  WHEN NOT MATCHED THEN
	INSERT VALUES (s.key, 'inserted');
}
step "pa_select2" { SELECT tableoid::regclass, * FROM pa_target ORDER BY key, val; }
step "c2" { COMMIT; }
step "a2" { ABORT; }

permutation "pa_merge1" "c1" "pa_merge2c_dup" "a2"
permutation "pa_merge1" "pa_merge2a" "c1" "pa_select2" "c2"
permutation "pa_merge1" "pa_merge2a" "a1" "pa_select2" "c2"
permutation "pa_merge2" "pa_merge2a" "c1" "pa_select2" "c2"
permutation "pa_merge2" "pa_merge2a" "a1" "pa_select2" "c2"
permutation "pa_merge2" "c1" "pa_merge2a" "pa_select2" "c2"
permutation "pa_merge3" "pa_merge2b_when" "c1" "pa_select2" "c2"
permutation "pa_merge1" "pa_merge2b_when" "c1" "pa_select2" "c2"
permutation "pa_merge1" "pa_merge2c_dup" "c1" "a2"
permutation "pa_update" "pa_merge2d" "c1" "pa_select2" "c2"
permutation "pa_update" "pa_merge2d" "a1" "pa_select2" "c2"
permutation "pa_move" "pa_merge2d" "c1" "pa_select2" "c2"
permutation "pa_move" "pa_merge2d" "a1" "pa_select2" "c2"
permutation "pa_delete" "pa_merge2d" "c1" "pa_select2" "c2"
permutation "pa_delete" "pa_merge2d" "a1" "pa_select2" "c2"
permutation "pa_insert" "pa_merge2d" "c1" "pa_select2" "c2"
permutation "pa_insert" "pa_merge2d" "a1" "pa_select2" "c2"

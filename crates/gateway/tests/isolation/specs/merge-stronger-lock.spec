# A row that a MERGE was about to update and that turned out to be one to delete, or one whose key
# changes, needs the stronger lock, which waits for whoever holds the key.

setup
{
  CREATE TABLE target (key int primary key, val int);
  INSERT INTO target VALUES (1, 10), (2, 20);
}

teardown
{
  DROP TABLE target;
}

session "s1"
setup { BEGIN; }
step "update1" { UPDATE target SET val = 11 WHERE key = 1; }
step "c1" { COMMIT; }

session "s2"
setup { BEGIN; }
step "share2" { SELECT * FROM target WHERE key = 1 FOR KEY SHARE; }
step "c2" { COMMIT; }

session "s3"
step "delete3" { MERGE INTO target t USING (VALUES (1)) s (key) ON t.key = s.key WHEN MATCHED AND t.val = 11 THEN DELETE WHEN MATCHED THEN UPDATE SET val = 0; }
step "move3" { MERGE INTO target t USING (VALUES (1)) s (key) ON t.key = s.key WHEN MATCHED THEN UPDATE SET key = CASE t.val WHEN 11 THEN 5 ELSE t.key END, val = 0; }
step "stay3" { MERGE INTO target t USING (VALUES (1)) s (key) ON t.key = s.key WHEN MATCHED AND t.val = 10 THEN DELETE WHEN MATCHED THEN UPDATE SET val = 0; }
step "select3" { SELECT * FROM target ORDER BY key; }

permutation "share2" "update1" "delete3" "c1" "c2" "select3"
permutation "share2" "update1" "move3" "c1" "c2" "select3"
permutation "update1" "share2" "delete3" "c2" "c1" "select3"
permutation "update1" "delete3" "c1" "share2" "c2" "select3"
permutation "update1" "stay3" "c1" "share2" "c2" "select3"

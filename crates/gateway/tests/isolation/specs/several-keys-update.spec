# Rows found by several keys, of the primary key and of another index, change before they are
# locked: the condition is checked again on each new row.

setup
{
  CREATE TABLE sk (id int PRIMARY KEY, a int, v varchar(9), n int);
  CREATE INDEX sk_a ON sk (a);
  CREATE INDEX sk_v ON sk (v);
  INSERT INTO sk VALUES (1, 10, 'x', 0), (2, 20, 'y', 0), (3, 30, 'z', 0), (4, 40, 'w', 0);
}

teardown { DROP TABLE sk; }

session s1
setup { BEGIN ISOLATION LEVEL READ COMMITTED; }
step s1n { UPDATE sk SET n = n + 10 WHERE id = 2; }
step s1a { UPDATE sk SET a = 99, v = 'q' WHERE id = 2; }
step s1b { UPDATE sk SET a = 30, v = 'z' WHERE id = 2; }
step s1d { DELETE FROM sk WHERE id = 2; }
step s1c { COMMIT; }

session s2
step s2i { UPDATE sk SET n = n + 1 WHERE id IN (2, 3); }
step s2a { UPDATE sk SET n = n + 1 WHERE a IN (20, 30); }
step s2v { UPDATE sk SET n = n + 1 WHERE v = ANY (ARRAY['y','z']::varchar[]); }
step s2o { DELETE FROM sk WHERE a = 20 OR a = 30; }
step s2s { SELECT * FROM sk ORDER BY id; }

permutation s1n s2i s1c s2s
permutation s1n s2a s1c s2s
permutation s1n s2v s1c s2s
permutation s1a s2i s1c s2s
permutation s1a s2a s1c s2s
permutation s1a s2v s1c s2s
permutation s1a s2o s1c s2s
permutation s1b s2a s1c s2s
permutation s1b s2v s1c s2s
permutation s1b s2o s1c s2s
permutation s1d s2i s1c s2s
permutation s1d s2o s1c s2s

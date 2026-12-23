# A row found by a key of another type than its column's, a cidr compared as an inet, changes
# before it is locked: the condition is checked again on the new row.

setup
{
  CREATE TABLE nets (c cidr PRIMARY KEY, n int);
  INSERT INTO nets VALUES ('10.0.0.0/8', 1), ('11.0.0.0/8', 1), ('12.0.0.0/8', 1);
}

teardown { DROP TABLE nets; }

session s1
setup { BEGIN ISOLATION LEVEL READ COMMITTED; }
step s1u { UPDATE nets SET n = n + 10 WHERE c = '10.0.0.0/8'; }
step s1k { UPDATE nets SET c = '13.0.0.0/8' WHERE c = '11.0.0.0/8'; }
step s1c { COMMIT; }

session s2
step s2u { UPDATE nets SET n = n + 1 WHERE c = '10.0.0.0/8'; }
step s2r { UPDATE nets SET n = n + 1 WHERE c > '10.0.0.0/8' AND c <= '12.0.0.0/8'; }
step s2d { DELETE FROM nets WHERE c = '10.0.0.0/8' AND n > 10; }
step s2s { SELECT * FROM nets ORDER BY c; }

permutation s1u s2u s1c s2s
permutation s1k s2r s1c s2s
permutation s1u s2d s1c s2s
permutation s1u s2r s1c s2s

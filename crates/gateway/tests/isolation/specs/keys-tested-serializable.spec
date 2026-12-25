# Every order in which a row that others refer to goes, or gets another key, while another session
# refers to it: SERIALIZABLE, ON DELETE NO ACTION ON UPDATE NO ACTION.
#
# Only the orders in which both servers find the same of two reasons: in the others the same
# statement fails with 40001 too, but one tells of the row and the other of the dependencies.

setup
{
  CREATE TABLE p (id int PRIMARY KEY, n int);
  CREATE TABLE c (id int PRIMARY KEY, p int DEFAULT 2 REFERENCES p ON DELETE NO ACTION ON UPDATE NO ACTION);
  INSERT INTO p VALUES (1, 1), (2, 2), (3, 3);
  INSERT INTO c VALUES (1, 1);
}

teardown
{
  DROP TABLE c, p;
}

session s1
setup		{ BEGIN ISOLATION LEVEL SERIALIZABLE; }
step s1n	{ SELECT count(*) FROM p; }
step s1x	{ DELETE FROM p WHERE id = 3; }
step s1c	{ COMMIT; }

session s2
setup		{ BEGIN ISOLATION LEVEL SERIALIZABLE; }
step s2n	{ SELECT count(*) FROM p; }
step s2y	{ INSERT INTO c VALUES (2, 3); }
step s2c	{ COMMIT; }

session s3
step s3s	{ SELECT p.id, c.id, c.p FROM c LEFT JOIN p ON c.p = p.id ORDER BY 2; }

permutation s1n s1x s1c s2n s2y s2c s3s
permutation s1n s1x s2n s2y s1c s2c s3s
permutation s1n s2n s1x s2y s1c s2c s3s
permutation s1n s2n s2y s1x s2c s1c s3s
permutation s1n s2n s2y s2c s1x s1c s3s
permutation s2n s1n s1x s2y s1c s2c s3s
permutation s2n s1n s2y s1x s2c s1c s3s
permutation s2n s1n s2y s2c s1x s1c s3s
permutation s2n s2y s1n s1x s2c s1c s3s
permutation s2n s2y s1n s2c s1x s1c s3s
permutation s2n s2y s2c s1n s1x s1c s3s

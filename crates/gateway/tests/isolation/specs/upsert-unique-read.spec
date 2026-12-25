# The row that ON CONFLICT DO NOTHING finds in the way was read, also when it is a unique index that
# leads to it.

setup
{
  CREATE TABLE p (id int PRIMARY KEY, mail int UNIQUE, n int);
  CREATE TABLE b (id int PRIMARY KEY);
  INSERT INTO p VALUES (1, 1, 0);
}

teardown
{
  DROP TABLE p, b;
}

session s1
setup		{ BEGIN ISOLATION LEVEL SERIALIZABLE; }
step nothing	{ INSERT INTO p VALUES (10, 1, 5) ON CONFLICT (mail) DO NOTHING; }
step several	{ INSERT INTO p VALUES (11, 1, 5), (12, 1, 5) ON CONFLICT (mail) DO NOTHING; }
step ins1	{ INSERT INTO b VALUES (1); }
step c1		{ COMMIT; }

session s2
setup		{ BEGIN ISOLATION LEVEL SERIALIZABLE; }
step read	{ SELECT count(*) FROM b; }
step upd	{ UPDATE p SET n = 1 WHERE id = 1; }
step c2		{ COMMIT; }

permutation nothing read upd ins1 c1 c2
permutation several read upd ins1 c2 c1
permutation read nothing ins1 upd c1 c2

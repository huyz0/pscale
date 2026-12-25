# A key that ON CONFLICT finds free, of a row that is not inserted since another of its keys is
# taken, was not read: whoever inserts it does not depend on it.

setup
{
  CREATE TABLE p (id int PRIMARY KEY, mail int UNIQUE);
  CREATE TABLE b (id int PRIMARY KEY);
  INSERT INTO p VALUES (1, 1);
}

teardown
{
  DROP TABLE p, b;
}

session s1
setup		{ BEGIN ISOLATION LEVEL SERIALIZABLE; }
step upsert	{ INSERT INTO p VALUES (10, 1) ON CONFLICT DO NOTHING; }
step ins1	{ INSERT INTO b VALUES (1); }
step c1		{ COMMIT; }

session s2
setup		{ BEGIN ISOLATION LEVEL SERIALIZABLE; }
step read	{ SELECT count(*) FROM b; }
step ins2	{ INSERT INTO p VALUES (10, 20); }
step c2		{ COMMIT; }

permutation upsert read ins2 ins1 c1 c2
permutation upsert read ins2 ins1 c2 c1
permutation read upsert ins1 ins2 c1 c2

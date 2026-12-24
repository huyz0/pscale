# pscale-syscat: notes for agents

- Do not edit `pg/`: change `scripts/pg-syscat.py` and record again.
- Nothing here is made before somebody asks for it: an idle database, and one whose catalogs nobody
  reads, holds none of its rows.
- Every object belongs to one user, number 10, whatever the session's is called.

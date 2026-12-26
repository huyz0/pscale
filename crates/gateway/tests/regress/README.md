# Postgres 17 regression files

`pg17/` holds files copied unchanged from the PostgreSQL 17.12 source, directory
`src/test/regress/sql/`; `../../../exec/tests/regress/pg17/` more of them, which the executor's
harness shares. `out/` is what a Postgres 17.12 answered to them, `setup.sql` the tables of
`test_setup.sql` they read (columns of type `name` as `text`), `known.tsv` and `floors.tsv` what
differs and how much matches. `../regress.rs` runs them on the server; the temporary tables of
`window`, `with` and `returning` are plain ones there, and no table of `with` refers to itself.
The tables of `merge` are made without `autovacuum_enabled=off`.

`pgvector/` holds files copied unchanged from pgvector 0.8.0, directory `test/sql/`, under the same
licence as Postgres; their names here begin with `pgvector_`.

Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group.
Portions Copyright (c) 1994, The Regents of the University of California.

Permission to use, copy, modify, and distribute this software and its documentation for any
purpose, without fee, and without a written agreement is hereby granted, provided that the above
copyright notice and this paragraph and the following two paragraphs appear in all copies.

IN NO EVENT SHALL THE UNIVERSITY OF CALIFORNIA BE LIABLE TO ANY PARTY FOR DIRECT, INDIRECT,
SPECIAL, INCIDENTAL, OR CONSEQUENTIAL DAMAGES, INCLUDING LOST PROFITS, ARISING OUT OF THE USE OF
THIS SOFTWARE AND ITS DOCUMENTATION, EVEN IF THE UNIVERSITY OF CALIFORNIA HAS BEEN ADVISED OF THE
POSSIBILITY OF SUCH DAMAGE.

THE UNIVERSITY OF CALIFORNIA SPECIFICALLY DISCLAIMS ANY WARRANTIES, INCLUDING, BUT NOT LIMITED
TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE. THE SOFTWARE
PROVIDED HEREUNDER IS ON AN "AS IS" BASIS, AND THE UNIVERSITY OF CALIFORNIA HAS NO OBLIGATIONS TO
PROVIDE MAINTENANCE, SUPPORT, UPDATES, ENHANCEMENTS, OR MODIFICATIONS.

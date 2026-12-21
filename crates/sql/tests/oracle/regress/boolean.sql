-- Ported from PostgreSQL 17 src/test/regress/sql/boolean.sql (PostgreSQL
-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then
-- each query statement, described; 0 left out that use a psql
-- variable (0) or fail in Postgres only for an object of the suite
-- not ported.
CREATE TABLE CHAR_TBL(f1 char(4));
CREATE TABLE FLOAT8_TBL(f1 float8);
CREATE TABLE INT2_TBL(f1 int2);
CREATE TABLE INT4_TBL(f1 int4);
CREATE TABLE INT8_TBL(q1 int8, q2 int8);
CREATE TABLE TEXT_TBL (f1 text);
CREATE TABLE VARCHAR_TBL(f1 varchar(4));
CREATE TABLE BOOLTBL1 (f1 bool);
CREATE TABLE BOOLTBL2 (f1 bool);
CREATE TABLE BOOLTBL3 (d text, b bool, o int);
CREATE TABLE booltbl4(isfalse bool, istrue bool, isnul bool);
--# describe
SELECT 1 AS one
--# describe
SELECT true AS true
--# describe
SELECT false AS false
--# describe
SELECT bool 't' AS true
--# describe
SELECT bool '   f           ' AS false
--# describe
SELECT bool 'true' AS true
--# describe
SELECT bool 'test' AS error
--# describe
SELECT bool 'false' AS false
--# describe
SELECT bool 'foo' AS error
--# describe
SELECT bool 'y' AS true
--# describe
SELECT bool 'yes' AS true
--# describe
SELECT bool 'yeah' AS error
--# describe
SELECT bool 'n' AS false
--# describe
SELECT bool 'no' AS false
--# describe
SELECT bool 'nay' AS error
--# describe
SELECT bool 'on' AS true
--# describe
SELECT bool 'off' AS false
--# describe
SELECT bool 'of' AS false
--# describe
SELECT bool 'o' AS error
--# describe
SELECT bool 'on_' AS error
--# describe
SELECT bool 'off_' AS error
--# describe
SELECT bool '1' AS true
--# describe
SELECT bool '11' AS error
--# describe
SELECT bool '0' AS false
--# describe
SELECT bool '000' AS error
--# describe
SELECT bool '' AS error
--# describe
SELECT pg_input_is_valid('true', 'bool')
--# describe
SELECT pg_input_is_valid('asdf', 'bool')
--# describe
SELECT * FROM pg_input_error_info('junk', 'bool')
--# describe
SELECT bool 't' or bool 'f' AS true
--# describe
SELECT bool 't' and bool 'f' AS false
--# describe
SELECT not bool 'f' AS true
--# describe
SELECT bool 't' = bool 'f' AS false
--# describe
SELECT bool 't' <> bool 'f' AS true
--# describe
SELECT bool 't' > bool 'f' AS true
--# describe
SELECT bool 't' >= bool 'f' AS true
--# describe
SELECT bool 'f' < bool 't' AS true
--# describe
SELECT bool 'f' <= bool 't' AS true
--# describe
SELECT 'TrUe'::text::boolean AS true, 'fAlse'::text::boolean AS false
--# describe
SELECT '    true   '::text::boolean AS true,
       '     FALSE'::text::boolean AS false
--# describe
SELECT true::boolean::text AS true, false::boolean::text AS false
--# describe
SELECT '  tru e '::text::boolean AS invalid
--# describe
SELECT ''::text::boolean AS invalid
--# describe
INSERT INTO BOOLTBL1 (f1) VALUES (bool 't')
--# describe
INSERT INTO BOOLTBL1 (f1) VALUES (bool 'True')
--# describe
INSERT INTO BOOLTBL1 (f1) VALUES (bool 'true')
--# describe
SELECT BOOLTBL1.* FROM BOOLTBL1
--# describe
SELECT BOOLTBL1.*
   FROM BOOLTBL1
   WHERE f1 = bool 'true'
--# describe
SELECT BOOLTBL1.*
   FROM BOOLTBL1
   WHERE f1 <> bool 'false'
--# describe
SELECT BOOLTBL1.*
   FROM BOOLTBL1
   WHERE booleq(bool 'false', f1)
--# describe
INSERT INTO BOOLTBL1 (f1) VALUES (bool 'f')
--# describe
SELECT BOOLTBL1.*
   FROM BOOLTBL1
   WHERE f1 = bool 'false'
--# describe
INSERT INTO BOOLTBL2 (f1) VALUES (bool 'f')
--# describe
INSERT INTO BOOLTBL2 (f1) VALUES (bool 'false')
--# describe
INSERT INTO BOOLTBL2 (f1) VALUES (bool 'False')
--# describe
INSERT INTO BOOLTBL2 (f1) VALUES (bool 'FALSE')
--# describe
INSERT INTO BOOLTBL2 (f1)
   VALUES (bool 'XXX')
--# describe
SELECT BOOLTBL2.* FROM BOOLTBL2
--# describe
SELECT BOOLTBL1.*, BOOLTBL2.*
   FROM BOOLTBL1, BOOLTBL2
   WHERE BOOLTBL2.f1 <> BOOLTBL1.f1
--# describe
SELECT BOOLTBL1.*, BOOLTBL2.*
   FROM BOOLTBL1, BOOLTBL2
   WHERE boolne(BOOLTBL2.f1,BOOLTBL1.f1)
--# describe
SELECT BOOLTBL1.*, BOOLTBL2.*
   FROM BOOLTBL1, BOOLTBL2
   WHERE BOOLTBL2.f1 = BOOLTBL1.f1 and BOOLTBL1.f1 = bool 'false'
--# describe
SELECT BOOLTBL1.*, BOOLTBL2.*
   FROM BOOLTBL1, BOOLTBL2
   WHERE BOOLTBL2.f1 = BOOLTBL1.f1 or BOOLTBL1.f1 = bool 'true'
   ORDER BY BOOLTBL1.f1, BOOLTBL2.f1
--# describe
SELECT f1
   FROM BOOLTBL1
   WHERE f1 IS TRUE
--# describe
SELECT f1
   FROM BOOLTBL1
   WHERE f1 IS NOT FALSE
--# describe
SELECT f1
   FROM BOOLTBL1
   WHERE f1 IS FALSE
--# describe
SELECT f1
   FROM BOOLTBL1
   WHERE f1 IS NOT TRUE
--# describe
SELECT f1
   FROM BOOLTBL2
   WHERE f1 IS TRUE
--# describe
SELECT f1
   FROM BOOLTBL2
   WHERE f1 IS NOT FALSE
--# describe
SELECT f1
   FROM BOOLTBL2
   WHERE f1 IS FALSE
--# describe
SELECT f1
   FROM BOOLTBL2
   WHERE f1 IS NOT TRUE
--# describe
INSERT INTO BOOLTBL3 (d, b, o) VALUES ('true', true, 1)
--# describe
INSERT INTO BOOLTBL3 (d, b, o) VALUES ('false', false, 2)
--# describe
INSERT INTO BOOLTBL3 (d, b, o) VALUES ('null', null, 3)
--# describe
SELECT
    d,
    b IS TRUE AS istrue,
    b IS NOT TRUE AS isnottrue,
    b IS FALSE AS isfalse,
    b IS NOT FALSE AS isnotfalse,
    b IS UNKNOWN AS isunknown,
    b IS NOT UNKNOWN AS isnotunknown
FROM booltbl3 ORDER BY o
--# describe
INSERT INTO booltbl4 VALUES (false, true, null)
--# describe
SELECT istrue AND istrue AND isnul FROM booltbl4
--# describe
SELECT isnul AND istrue AND istrue FROM booltbl4
--# describe
SELECT isfalse AND isnul AND istrue FROM booltbl4
--# describe
SELECT istrue AND isfalse AND isnul FROM booltbl4
--# describe
SELECT isnul AND istrue AND isfalse FROM booltbl4
--# describe
SELECT isfalse OR isnul OR isfalse FROM booltbl4
--# describe
SELECT isfalse OR isfalse OR isnul FROM booltbl4
--# describe
SELECT isnul OR isfalse OR isfalse FROM booltbl4
--# describe
SELECT isfalse OR isnul OR istrue FROM booltbl4
--# describe
SELECT istrue OR isfalse OR isnul FROM booltbl4
--# describe
SELECT isnul OR istrue OR isfalse FROM booltbl4
--# describe
SELECT 0::boolean
--# describe
SELECT 1::boolean
--# describe
SELECT 2::boolean

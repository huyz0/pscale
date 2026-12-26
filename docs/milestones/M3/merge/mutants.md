# MERGE and FULL JOIN: surviving mutants

448 mutants of the lines that this part adds or changes in `pscale-exec`, `pscale-sql` and `pscale-gateway`: 41 survive, 90.8% are caught. All were
put in one build, each behind a switch on its number (the scripts: `/mnt/project-files/pscale-exec/mutants-one-build` in
the project's files), and ran against the tests of these crates, their recorded statements and plans, and the recorded
sessions, regress files and isolation specs of `crates/gateway`. 219 more do not compile and are not counted. What was
caught before the first review was not tried again on the code after it. The tests of random schedules were left out for
the last hundred. The reasons come from reading the code; they are not proved.

| Survivors | Why they survive |
|---|---|
| `exec/eval/choose.rs`: `41:14 replace <= with >` | Whether few rows are parted without lists of their own: the rows are the same. |
| `exec/expr/typing.rs`: `169:9 replace Expr::plain_ty with None`; `170:13`, `171:13`, `174:13`, `177:13 delete match arm` | A short way to an expression's type; without it the whole schema is built and says the same. |
| `exec/ops/join/mod.rs`: `446:17 replace \|\| with && in fork` | A join whose right side is still an operator is not asked for a copy. |
| `exec/ops/project.rs`: `136:40`, `200:55 delete !` | Whether a value computed twice is computed once: only values that depend on nothing else are shared. |
| `exec/ops/project.rs`: `167:9 replace cut with ()`; `275:9 replace all with ()` | What the input may leave out, or that all its rows will be read: a hint for speed. |
| `exec/plan/schema.rs`: `386:5 replace check_tests with Ok(())` | A check of a plan that the binder has made right already. |
| `exec/plan/schema.rs`: `446:34 replace == with !=` | Whether a left column may be null is read only by checks of the plan above a join. |
| `exec/ops/join/build.rs`: `91:21 replace && with \|\|`; `91:35 replace < with <=`; `132:18 replace > with >=` | Rows with a null key are looked for where there are none, or none are added. |
| `exec/ops/join/full.rs`: `44:42`, `52:40 replace < with <=`; `52:28 replace && with \|\|`; `54:39 replace + with *` | At the limit of a batch: the rows that are left come in this batch or in the next. |
| `gateway/dml.rs`: `115:41 replace && with \|\|` | Looks for rows in the way of a write without `ON CONFLICT`, and nothing reads what is found. |
| `gateway/dml/add.rs`: `97:26 replace match guard met.is_some() with false` | What is kept of a row that met another is not read. |
| `gateway/dml/add.rs`: `122:9 replace find with Ok(false)` | A second change of a row is found again when it is locked, since the statement itself has changed it: the same error, or the same row passed over, later. |
| `gateway/dml/recheck.rs`: `74:27 replace < with <=`; `75:29 replace - with +` | The plan over tables of one row gives no more rows than are asked for. |
| `sql/plan/full.rs`: `26:47 replace \|\| with &&` | What has a key at once has one with values for the parameters too. |
| `sql/plan/full.rs`: `74:42 replace match guard with true`; `85:5 replace tests with true` | Goes into the sides of what is no comparison of conditions: no key comes or goes there. |
| `sql/plan/full.rs`: `109:13 delete match arm (Some(_), _)` | `true = x` was turned round before. |
| `sql/plan/joined.rs`: `175:77 replace == with !=` | The number is read by the rows' marks and stays in any case. |
| `sql/plan/joined.rs`: `253:9 delete field searches`; `254:9 delete field rows` | A table of one row is read whole, whatever its size is said to be. |
| `sql/bind/dml.rs`: `288:17`, `318:47 delete -`<br>`sql/bind/merge.rs`: `301:66 delete -` | The position of a column that the statement does not name, or of an empty list, which the grammar does not have. |
| `sql/bind/grouping.rs`: `346:9 replace reads_merged with true` | An expression without merged columns is copied as it is. |
| `sql/bind/merge.rs`: `105:39 replace - with +`, `with /`; `343:56 replace + with *` | Which queries around `merge_action()` are said to read from outside: the plan looks at the columns that they read. |
| `sql/bind/route.rs`: `193:77 replace && with \|\|` | A column given whole and by a part is refused with the same error where its values are put together. |
| `sql/plan/program/test.rs`: `50:9 delete match arm 0` | An `AND` of nothing is true. |

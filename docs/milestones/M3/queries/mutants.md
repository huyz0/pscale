# The rest of the query language: surviving mutants

2,606 mutants over the files that M3.140 to M3.146 added or grew in `pscale-exec`, `pscale-sql`, `pscale-gateway`,
`pscale-store` and `pscale-txn`: 235 survive, 91.0% are caught. All were put in one build:
`cargo mutants --list --json` gives each change, a script writes it beside the original behind a switch on its number,
and one environment variable chooses which of them runs (the scripts: `/mnt/project-files/pscale-exec/mutants-one-build`
in the project's files). Each ran against the tests of these crates that reach it and take under 25 s, the statements
of `crates/sql/tests/oracle` and the plans of `crates/sql/tests/plans`, and against the recorded sessions, regress files and isolation
specs of `crates/gateway`. A mutant that never ends counts as caught. Lines are those of the code
before it was put on top of subqueries as values, `LATERAL`, text indexes and `DISTINCT ON`; what changed in it for them was not
mutated again.

2,142 were caught in the code before `EXPLAIN` came in; the 464 others were placed again in the code after it and ran again.
The tests of random schedules in `pscale-node` and `pscale-txn` were left out, so some that are listed here for how sessions
wait for each other may be caught by those. The reasons come from reading the code; they are not proved.

| Survivors | Why they survive |
|---|---|
| `exec/expr/window.rs`: `82:18 replace match guard t.kind == TypeKind::Int4 with true`; `110:31 replace \|\| with &&`; `110:54 replace \|\| with &&`; `123:9 replace WindowFunc::nullable -> bool with true`; `123:9 replace WindowFunc::nullable -> bool with false`; `124:13 delete match arm WindowFunc::Agg(a)`; `125:18 delete !` | A check of a plan that the binder has made right already, or whether a result may be null, which nothing reads above a window. |
| `exec/plan/schema.rs`: `146:25 delete match arm (FrameMode::Range, _)` | A check of a plan that the binder has made right already: a distance has one key. |
| `exec/plan/schema/init.rs`: `51:72 replace < with <=` | A check of a plan that the binder has made right already: a recursion never reads its own number as its work. |
| `exec/ops/agg/copied.rs`: `39:17 delete match arm Values::I32(v)`; `40:17 delete match arm Values::I64(v)` | The way for every type gives the same order as the one for integers, more slowly. |
| `exec/ops/agg/copied.rs`: `106:44 replace > with >=`; `175:46 replace > with >=`; `232:37 replace > with >=`; `232:41 replace + with *` | At the limit both ways give the same: a frame that starts where the last ended, or one frame that failed and is taken once more by itself. |
| `exec/ops/agg/one.rs`: `40:13 delete match arm State::Pick(p)`; `46:13 delete match arm State::Vectors(v)` | The general way empties the state too, and allocates it again. |
| `exec/ops/agg/one.rs`: `61:13 delete match arm State::Vectors(v)`; `61:36 replace * with +`; `61:36 replace * with /`; `89:23 replace += with *=`<br>`exec/ops/agg/vectors.rs`: `43:19 replace += with *=`; `43:46 replace * with +`; `43:46 replace * with /`<br>`exec/ops/window/args.rs`: `129:61 replace + with *`<br>`gateway/dml/seen.rs`: `68:43 replace * with /`; `68:43 replace * with +`; `68:63 replace + with -`; `68:63 replace + with *`; `69:73 replace + with -` | How much memory is asked for. |
| `exec/ops/agg/seen.rs`: `49:22 replace < with <=` | A selection of every row is the batch itself. |
| `exec/ops/agg/slide.rs`: `411:27 replace < with <=` | Asks for no room when there is just enough. |
| `exec/ops/agg/spread.rs`: `300:43 replace > with >=` | Which value may be taken back from a sum of numerics: false adds the frame up again from its first row, with the same answer. |
| `exec/ops/common.rs`: `153:9 replace Rows::rest with ()`; `154:13 delete match arm From::Op(op)`; `155:13 delete match arm From::Loop(l)`<br>`exec/ops/lock.rs`: `236:9 replace <impl Operator for LockRows>::rest with ()`<br>`exec/ops/recursion.rs`: `139:9 replace Loop::rest with ()` | Lets go of a storage buffer earlier; the next call does so anyway. |
| `exec/ops/common.rs`: `185:22 replace < with <=`; `185:22 replace < with >`; `185:22 replace < with ==`; `186:23 replace -= with /=`; `186:23 replace -= with +=`; `188:22 replace > with >=`; `192:44 replace - with +`; `192:44 replace - with /`; `198:33 replace + with *`; `198:53 replace + with *`; `198:71 replace * with /`; `198:71 replace * with +`; `204:24 replace - with +`; `204:24 replace - with /` | When a kept batch is freed and how much memory it is taken to have. A batch is given as a copy while others may read it, so a wrong count keeps it longer. |
| `exec/ops/common.rs`: `225:53 replace == with !=` | Buffers are used again only if the types are the same; the types of one query's columns do not change. |
| `exec/ops/common.rs`: `259:17 delete match arm From::Failed(e)` | The error is kept for a second reader, and the first has ended the statement. |
| `exec/ops/common.rs`: `268:29 replace match guard keep && out.rows() == 0 with false` | An empty batch is passed on instead of skipped, and its reader asks for the next. |
| `exec/ops/recursion.rs`: `57:24 replace > with >=`; `58:40 replace - with +`; `63:51 replace + with *`; `63:58 replace <= with >` | How much memory is asked for, and how many rows are in one batch of the work. |
| `exec/ops/recursion.rs`: `151:23 replace += with *=`; `151:23 replace += with -=`; `156:19 replace < with <=`; `169:27 replace + with *`; `169:31 replace <= with >`; `183:19 replace += with *=` | How many steps are put in one batch: the rows and their order are the same. |
| `exec/ops/lock.rs`: `145:32 replace * with /`; `145:32 replace * with +` | How many rows are tried at a time once all of the last were another's. |
| `exec/ops/lock.rs`: `211:9 replace <impl Operator for LockRows>::schema -> &Arc<Schema> with Box::leak(Box::new(Arc::new(Default::default())))` | The schema of the operator is read where the plan is built, from the node. |
| `exec/ops/lock.rs`: `247:9 replace <impl Operator for LockRows>::bound with ()` | How many rows are asked for at a time; the `LIMIT` above stops at its number. |
| `exec/ops/source.rs`: `156:9 replace TableSource::lock -> Result<Vec<Found>> with Ok(vec![])`; `163:9 replace TableSource::locked -> Result<bool> with Ok(false)`; `163:9 replace TableSource::locked -> Result<bool> with Ok(true)` | The default of a source without locks, whose plans have none. |
| `exec/scalar/init.rs`: `21:9 replace LazyValues::rows -> Result<bool> with Ok(false)`; `21:9 replace LazyValues::rows -> Result<bool> with Ok(true)`; `25:9 replace LazyValues::put -> Result<()> with Ok(())` | The default of an environment without rows, which no plan with such values gets. |
| `exec/ops/window/args.rs`: `249:23 replace match guard e.state == SqlState::OutOfMemory with false` | Out of memory within one argument's row: the statement fails with the same error when that row is given. |
| `exec/ops/window/calls.rs`: `438:40 replace match guard at == p with false` | The partition asked for last is looked up again. |
| `exec/ops/window/frame.rs`: `133:50 delete -` | Any number but that of the first partition, which is 0, says that none was seen. |
| `exec/ops/window/frame.rs`: `184:9 replace Framer::grows -> bool with false`; `222:65 replace && with \|\|` | Which of two ways gives a frame, the slower for more cases. |
| `exec/ops/window/marks.rs`: `61:31 replace > with >=`; `149:27 replace match guard c.validity.is_none() with false`; `150:27 replace match guard c.validity.is_none() with false`; `151:27 replace match guard c.validity.is_none() with false` | The way for every type gives the same marks as the one for integers; and the first row of all is marked at the start only. |
| `exec/ops/window/mod.rs`: `183:57 replace / with %` | How many rows are given in a batch where results are long. |
| `exec/ops/window/mod.rs`: `239:24 replace > with ==`; `239:24 replace > with >=`; `239:24 replace > with <` | Cuts a column that has the right length already; after an error the batch has as many rows as it says, whatever its columns hold beyond. |
| `exec/ops/window/range.rs`: `88:73 replace > with >=`; `148:56 replace > with >=`; `162:63 replace > with >=` | Told apart by an infinite value, which is above or below zero and never zero. |
| `gateway/answer.rs`: `185:29 replace > with >=`; `190:50 replace + with *`; `191:46 replace + with *` | How much memory is asked for, and an empty batch that is kept and sends nothing. |
| `gateway/dml/look.rs`: `156:9 replace Target<'_>::key_or_none -> Result<bool> with Ok(false)`; `156:9 replace Target<'_>::key_or_none -> Result<bool> with Ok(true)`; `157:35 delete !`; `157:55 replace && with \|\|` | Which rows are looked for ahead: for one that is not, the insert finds what is in its way by itself, one row at a time. |
| `gateway/dml/look.rs`: `107:39 replace && with \|\|` | A key that no row has in its way is looked for in vain. |
| `gateway/dml/look.rs`: `172:24 replace += with *=`; `184:42 replace + with *`; `184:42 replace + with -`; `200:46 replace + with *` | How much memory is asked for, and after how many bytes the rows are looked for in parts. |
| `gateway/dml/seen.rs`: `103:5 replace hash -> u64 with 1`; `103:5 replace hash -> u64 with 0` | One hash for all keys: they are compared in full. |
| `gateway/dml/conflict.rs`: `81:9 replace Target<'_>::sets_keys -> bool with true`; `87:9 replace Target<'_>::waits_for -> bool with true`; `87:59 replace && with \|\|` | Rows are updated sooner than they need be; or a list is run in parts. |
| `gateway/dml/conflict.rs`: `138:37 replace + with *` | After how many bytes the rows met are updated. |
| `gateway/pace.rs`: `64:9 delete match arm PhysicalPlan::Append{inputs, ..}`; `95:16 replace match guard [COPIED_ROWS, MET_ROWS, WRITTEN_ROWS] .map(u64::from) .contains(&table.id) with true`; `95:16 replace match guard [COPIED_ROWS, MET_ROWS, WRITTEN_ROWS] .map(u64::from) .contains(&table.id) with false`; `102:9 delete match arm PhysicalPlan::Common{..} \| PhysicalPlan::Values{..} \| PhysicalPlan::PkGet{..} \| PhysicalPlan::IndexScan{..}`; `116:9 delete match arm PhysicalPlan::Append{inputs, ..}` | Whether a statement moves the other sessions off its thread before it runs. |
| `gateway/planning.rs`: `8:19 replace > with >=`; `8:24 replace << with >>` | Whether planning a long text moves the other sessions off its thread. |
| `gateway/see.rs`: `134:60 replace match guard p.prepared.is_planned_under(bind) with false`; `149:42 replace match guard p.prepared.is_planned_under(bind) with false`; `149:42 replace match guard p.prepared.is_planned_under(bind) with true` | Whether a table is locked before the catalog is read, which saves a look: without it the lock is taken after. |
| `gateway/see.rs`: `61:38 replace match guard one \|\| group != db.home() with true`; `61:51 replace != with ==` | In which order a table's lock and the snapshot are asked for from the group that has the table; with the lock first the snapshot is newer, and with it later it is taken again. |
| `gateway/session.rs`: `345:16 replace < with <=` | A client that asks for all rows gets them after the statement has run out instead of on the way. |
| `gateway/error.rs`: `25:9 replace Failure::is_of_a_row -> bool with true` | Rows met before the failed one are updated although the statement fails and undoes them. If the wait for the failed one timed out and the update fails too, its error is told, as Postgres does and the code here does not (the crate's README has it). |
| `sql/bind/conflict.rs`: `103:13 delete field not_null from struct ColumnDef expression`; `121:13 delete field searches from struct TableDef expression`; `122:13 delete field checks from struct TableDef expression`; `123:13 delete field rows from struct TableDef expression` | Fields of the table that stands for the rows met, which has neither keys nor indexes to be found by: they are read for the paths to a table, and it is read as a whole. |
| `sql/plan/joined.rs`: `69:13 delete field searches from struct TableDef expression`; `70:13 delete field rows from struct TableDef expression` | Fields of the tables that stand for a changed row and what is beside it: they are read for the paths to a table, and these are read as a whole. |
| `sql/bind/dml.rs`: `142:25 delete -`; `185:50 delete -`; `224:82 delete -`; `303:65 delete -` | The place in the text of an error that cannot come: a column that was not named by the statement, and is computed by its own default. |
| `sql/bind/select.rs`: `110:61 delete -`; `146:18 delete -`; `209:70 delete -` | The place in the text for a target that the statement did not write, of which no error comes. |
| `sql/bind/setops.rs`: `81:30 delete -`; `267:50 delete -` | The place in the text for a part without one, of which no error comes. |
| `sql/bind/with/form.rs`: `410:21 delete match arm Some(N::SortBy(k))`; `410:68 delete -` | The place in the text where a `SortBy` has no expression, which the parser never gives; and that of the expression otherwise, which is where the node says. |
| `sql/bind/setops.rs`: `213:38 replace > with >=`; `213:38 replace > with ==` | At the very limit of the depth, one level sooner. |
| `sql/bind/setops.rs`: `237:36 replace == with !=`; `237:45 replace && with \|\|`; `237:63 replace && with \|\|`; `237:73 replace \|\| with &&`; `237:76 delete !` | How many levels a member counts towards the limit of the depth. |
| `sql/bind/with/form.rs`: `116:23 replace > with ==`; `116:23 replace > with >=`; `120:20 replace -= with /=` | At the very limit of the depth, one level sooner; the count is not read again after an error. |
| `sql/bind/with/form.rs`: `212:13 delete match arm N::MergeWhenClause(c)` | `MERGE` is refused after this check. |
| `sql/bind/with/form.rs`: `348:21 replace + with *` | Takes a query off lists that no longer have it. |
| `sql/bind/with.rs`: `331:36 replace > with >=` | Which of the copies of a query keeps its first numbers. |
| `sql/bind/with.rs`: `349:27 replace > with ==`; `349:27 replace > with >=` | The same for its columns' names. |
| `sql/bind/with.rs`: `106:68 replace + with *` | From which depth queries are kept instead of put where they are read, which gives the same rows. |
| `sql/bind/window.rs`: `70:49 replace - with /`; `77:30 replace == with !=`; `77:37 replace && with \|\|`; `78:40 delete !` | Which text two windows are compared by: one that is not taken for the same gets a node of its own, with the same answer. |
| `sql/bind/window.rs`: `371:18 replace match guard fitting.contains(&preferred) with true` | No type can be cast to two of a key's types of distance without being one of them. |
| `sql/bind/window_call.rs`: `49:34 replace \|\| with &&` | No aggregate over a window has an unsupported result or a third argument today; both are refused later as well. |
| `sql/bind/parts.rs`: `82:9 replace Statement::each_expr with ()` | Finds the types that are measured and the slots of literals beyond a write's relations; without it the plan is made for those literals alone. |
| `sql/bind/setops/rows.rs`: `249:14 replace match guard !inner.iter().any(\|(_, e)\| e.is_volatile()) with true` | A projection of a member that calls a volatile function keeps it: each of its columns is read once. |
| `sql/ir/about.rs`: `61:9 replace Expr::has_window -> bool with false`; `62:39 replace \|\| with &&` | Names a column for `EXPLAIN` where a window's result is sorted by. |
| `sql/ir/rel.rs`: `430:35 replace \|\| with &&` | A step is read by a subquery only after the queries of its own `WITH` are put in place. |
| `sql/plan/generic.rs`: `71:11 replace *= with +=`; `71:11 replace *= with /=`; `74:31 replace * with /`; `74:31 replace * with +`; `74:49 replace + with *`; `74:53 replace + with *`; `74:53 replace + with -` | How much memory a kept plan is taken to have. |
| `sql/plan/inits.rs`: `128:26 replace == with !=`; `135:68 replace * with /`; `135:68 replace * with +`; `143:39 replace + with *`; `143:53 replace * with +` | How many rows a recursion is taken to have where another was planned first. |
| `sql/plan/locks.rs`: `71:23 replace += with -=`; `72:24 replace - with +`; `72:24 replace - with /`; `158:29 replace - with /`; `158:29 replace - with +` | Which numbers new columns get: none that is taken, in this case too, since the counter only has to move. |
| `sql/plan/locks.rs`: `135:29 replace > with >=`<br>`sql/plan/prune.rs`: `71:30 replace < with <=`; `267:19 replace < with <=`; `267:19 replace < with ==`; `267:19 replace < with >` | A projection of the same columns more. |
| `sql/plan/subquery.rs`: `69:35 replace += with -=`; `69:35 replace += with *=`; `70:36 replace - with +`; `70:36 replace - with /` | Which numbers new columns get, that nothing but the step read when this ran. `EXISTS`, `LATERAL` and row locks number theirs so too since, and were not tried. |
| `sql/plan/prune.rs`: `164:13 delete match arm Rel::Append{inputs, ..}`; `165:13 delete match arm Rel::Common(c)`; `174:5 replace by_place with ()` | What a subquery within an expression reads. The binder and the planner put every one that runs today in a join or an init value; what is left is refused by the executor. |
| `sql/bind/with/copy.rs`: `94:9 delete match arm Expr::Subquery{rel, ..}` | The same: a subquery that is left in an expression is refused by the executor. |
| `sql/plan/pushdown.rs`: `232:41 replace && with \|\|` | A condition that reads no column is computed below the locks instead of above. |
| `sql/plan/quals.rs`: `224:9 delete match arm P::Append{inputs, ..}` | The order of conditions within a member of a union, by their cost. |
| `sql/plan/sizes.rs`: `25:40 replace match guard table.id != MET_ROWS with true` | The rows met are asked for in the catalog, which has no such table. |
| `sql/plan/paths.rs`: `119:5 replace has_locks -> bool with true`; `119:5 replace has_locks -> bool with false`; `119:37 replace \|\| with &&` | Whether the plan that looks at a changed row again is searched for a better path; it reads one row of each table. |
| `sql/plan/joined.rs`: `177:5 replace recheck -> Option<&mut P> with None` | The order of conditions in the plan that looks at a changed row again. |
| `sql/plan/mod.rs`: `240:5 replace do_update -> Option<&mut Statement> with None`; `241:9 delete match arm Statement::Insert{conflict, ..}` | The filters of an `ON CONFLICT`'s update stay above the one row that it reads. |
| `store/part/at.rs`: `370:40 replace < with >`; `373:26 replace \|\| with &&` | After an answer that is short for want of rows to lock the loop ends for another reason as well: none is wanted any more. |
| `sql/bind/select.rs`: `116:38 replace && with \|\|` | A key of the order that equals a column of the list is that column, and never one set aside. |
| `sql/bind/select.rs`: `134:75 replace && with \|\|`; `134:78 delete !`; `135:43 replace && with \|\|` | In which order windows of different keys are computed under `DISTINCT`: rows without an `ORDER BY` may come in another order. |
| `sql/bind/with.rs`: `220:32 replace == with !=` | By which side's numbers the columns of a recursion are read; all of them are kept, and read by their place. |
| `sql/bind/with.rs`: `281:56 replace + with -`; `281:56 replace + with *` | Which queries around one are said to read the outer query: one more, that does so as well. |
| `sql/bind/with.rs`: `386:13 replace && with \|\|` | A query of a `WITH` is computed once where it might be put twice, with the same rows. |
| `sql/plan/statement.rs`: `155:13 delete match arm Statement::Insert{..}` | Which columns are copied beside a function that gives rows; those of an insert are read by the projection above it, which counts. |
| `exec/ops/common.rs`: `65:5 replace reads_init -> bool with false`; `66:28 replace \|= with &=` | OPEN: whether a value of a recursion's step is computed anew. No statement was found in which such a value is an expression, and not a subquery. |
| `exec/ops/common.rs`: `80:9 delete match arm InitValue::Recursion(r)` | When rows that a step reads twice are freed. They are made again if read again. |
| `exec/ops/lock.rs`: `300:30 delete !` | Builds the operators that look at a row again anew instead of using them again: more slowly, with the same answer. |
| `gateway/dml.rs`: `103:37 replace && with \|\|` | Looks ahead for rows in the way more often, and finds the same. |
| `gateway/dml.rs`: `230:26 replace match guard met.is_some() with false` | Keeps the row to insert for `RETURNING` too where another was met, and nobody asks for it. |
| `gateway/dml.rs`: `253:9 replace Target<'_>::find -> Result<bool> with Ok(false)` | A row that a joined write meets twice is seen to be written by this statement when its lock comes, one step later, and is passed over then. |
| `gateway/dml/alone.rs`: `86:45 replace && with \|\|` | Asks for a lock that it has. |
| `gateway/dml/conflict.rs`: `160:44 replace == with !=`; `271:44 replace == with !=`; `277:12 delete !`; `277:18 replace && with \|\|`; `277:21 delete !`; `279:60 replace \|\| with &&` | OPEN: whether the row in the way is still under its key once it is locked. It takes a change by another between the look into the index and the lock, which no session here can time. |
| `sql/bind/setops.rs`: `176:13 delete field join from struct super::Item expression` | The columns of a union have no table's name in either case. |
| `sql/plan/every.rs`: `45:9 delete match arm P::Keyed{input, ..}` | OPEN: a write of a `WITH` that is read only below a scan by an index of rows kept by their key. |
| `sql/plan/every.rs`: `54:9 delete match arm P::Expand{input, sets, on, ..}` | OPEN: a function in `FROM` that reads a write of a `WITH`. Three statements with one give the same. |
| `txn/engine/row.rs`: `309:26 replace match guard self.txns[&id].writes.get_at(own, view.mark).is_some() with true` | Whether a row that this transaction locked or wrote before is as seen. Nobody else can have changed it since, so the question asked otherwise has the same answer. |

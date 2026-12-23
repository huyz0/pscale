# What a written row costs: surviving mutants

The mutants `cargo mutants` left alive in the write path of `pscale-bucket`, `pscale-exec`, `pscale-txn`,
`pscale-store` and `pscale-gateway`, each with why no test tells it from the original; totals and method are in
[VERIFIED.md](VERIFIED.md). Each entry is `file:line:column: mutation`. Rows marked OPEN are not equivalences.

## pscale-bucket

| Survivors | Why they survive |
|---|---|
| `memtable.rs:184:21: replace == with != in Memtable::apply_sorted`<br>`memtable.rs:184:26: replace && with \|\| in Memtable::apply_sorted`<br>`memtable.rs:184:50: replace >= with < in Memtable::apply_sorted` | Only speed: which of two ways writes a sorted list. Tests hold that both give the same. |

## pscale-exec

| Survivors | Why they survive |
|---|---|
| `row.rs:200:9: replace Decoder::plan_from with ()`<br>`row.rs:200:17: replace == with != in Decoder::plan_from`<br>`row.rs:225:29: replace > with < in Decoder::decode` | Only speed: when the leading columns are read by a table of offsets. Tests hold that both ways give the same. |

## pscale-txn

| Survivors | Why they survive |
|---|---|
| `keys.rs:259:34: replace / with * in Keys::tidy`<br>`keys.rs:259:43: replace > with < in Keys::tidy`<br>`keys.rs:259:43: replace > with == in Keys::tidy`<br>`keys.rs:259:43: replace > with >= in Keys::tidy`<br>`keys.rs:260:36: replace * with + in Keys::tidy`<br>`keys.rs:260:36: replace * with / in Keys::tidy` | When the index of a table that empties shrinks, and how much room it keeps: speed only. A test holds that it does. |
| `keys.rs:273:21: replace \| with ^ in spread` | The two halves share no bit. |

## pscale-store

| Survivors | Why they survive |
|---|---|
| `sight.rs:50:13: delete match arm Some(Memory::Has(ts)) in Start<'_>::run`<br>`store.rs:392:24: replace match guard !waiter.is_asked() with false in Store::outcome`<br>`waiter.rs:38:9: replace Waiter::is_asked -> bool with true`<br>`waiter.rs:43:9: replace Waiter::takes_over -> bool with true`<br>`store.rs:382:12: delete ! in Store::commit` | Only speed: a longer way to the same view, or a session that looks once more whether it is to write the next flush. |
| `locked.rs:45:20: delete ! in Locked<'_>::post` | OPEN, not equivalent: what a member of a group of several nodes asks of its leader. The write path has one node. |

## pscale-gateway

| Survivors | Why they survive |
|---|---|
| `block/begin.rs:33:25: delete field session from struct Limits expression in Block::begins` | Only speed: whether the only session at work syncs on its own thread. |
| `dml.rs:79:23: replace \|\| with && in write` | OPEN, not equivalent: a list runs at the end of its batch, not when it is full: the same answers, but the entries of one whole batch in memory. No test sees when a list runs. |
| `dml.rs:93:9: replace Target<'_>::needs -> Option<Vec<bool>> with None` | Only speed: a delete reads columns that it does not use. |
| `dml.rs:159:21: replace == with != in Target<'_>::update`<br>`dml.rs:317:25: replace != with == in Target<'_>::changed`<br>`dml.rs:317:45: replace && with \|\| in Target<'_>::changed`<br>`dml.rs:317:54: replace == with != in Target<'_>::changed`<br>`dml.rs:404:46: replace != with == in Target<'_>::mode` | OPEN, not equivalent: which of two row locks an update of a key takes, and whether it notes it. Only `FOR KEY SHARE` and foreign keys, which are refused so far, tell them apart. |
| `dml.rs:198:26: replace && with \|\| in Target<'_>::index` | More entries are locked: those of an index that is not unique, which no other row has, and those that the claim after it takes anyway. |
| `dml.rs:464:14: replace < with <= in failed` | Asked only of an operation that failed, which is in the list. |
| `dml/list.rs:62:28: replace > with >= in List::finish` | One byte more or less is kept. |
| `pace.rs:51:5: replace may_take_long -> bool with true`<br>`pace.rs:52:48: replace match guard table.id == WRITTEN_ROWS with true in may_take_long`<br>`pace.rs:52:48: replace match guard table.id == WRITTEN_ROWS with false in may_take_long`<br>`pace.rs:52:57: replace == with != in may_take_long`<br>`pace.rs:53:9: delete match arm PhysicalPlan::Values{..} \| PhysicalPlan::PkGet{..} \| PhysicalPlan::IndexScan{..} in may_take_long`<br>`pace.rs:56:9: delete match arm PhysicalPlan::Filter{input, ..} \| PhysicalPlan::Project{input, ..} \| PhysicalPlan::Limit{input, ..} in may_take_long`<br>`pace.rs:84:33: replace - with + in Pace::step`<br>`pace.rs:84:33: replace - with / in Pace::step` | Whether other sessions' tasks are moved off the thread before a step that may take long: speed only. |

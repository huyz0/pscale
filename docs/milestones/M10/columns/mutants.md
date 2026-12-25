# Columns in search indexes: surviving mutants

`cargo mutants` lists 784 for what this part changed, in eight crates. 647 of them were put in one build, each behind
a switch on its number, as for the text part. Of the other 137, 123 do not compile, mostly since they give a value of a
type that has none to give, and 14 are caught, tried with a build each.

At first 64 of the 647 were not caught. For 42 there are new tests or assertions, among them that memory is asked for
before it is taken, that a plan for any parameters renumbers the subqueries that a condition reads, and that `EXPLAIN
ANALYZE` shows a search that never ran as the search it is. The code of five is gone, as it was not needed: two arms of
`Condition::may_hold` and one case of a value that is no number. The other 17 are below. The reasons come from reading
the code.

| Survivors | Why they survive |
|---|---|
| `exec/ops/source.rs`: `TableSource::nearest` and `TableSource::matching` with `Ok(None)` | It is what they give. |
| `gateway/search/about.rs`: `\|` with `^` in `Definitions::of` | The two flags share no bit. |
| `gateway/source/matching.rs`: `*` with `+` in twice the weight of the conditions<br>`near.rs`: `+` with `*` before the weight of the conditions; `+` with `-` before the room of few rows<br>`ranked.rs`: `*` with `+` in the words' weight; `+` with `-` and with `*` before that of the conditions | How much a search says it takes before it begins: more or less is set right once the keys are there. What a row takes is tested by itself. |
| `gateway/source/matching.rs`: `&&` with `\|\|` in what makes a predicate short; `+` with `*` in its size | A long query is compared with rows that others write where it would not be, or priced otherwise: the time that takes, not the answer. |
| `gateway/source/made.rs`: `<` with `<=` against `BYTES`<br>`search/columns/read.rs`: `<` with `<=` against a piece; `*` with `+` in the next piece | One row more in a batch, or batches that grow slower: the rows are the same. |
| `gateway/source/ranked.rs`: `counts` with `Ok(None)` | The texts are counted by a scan instead, which takes longer. `scripts/matching-vs-pg.sh` measures it. |
| `search/columns.rs`: `-1` with `1` in the generation of a field's values | It counts updates in place, which this index never makes, and nothing that it does reads the number. |
| `sql/explain/words.rs`: `&&` with `\|\|` in the way down to the scan | A scan has no inputs, and what has some is no scan. |

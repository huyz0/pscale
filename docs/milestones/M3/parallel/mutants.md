# One query on several cores: surviving mutants

The mutants `cargo mutants --in-diff` left alive in what this part adds or changes (AC-240), each with why no test
tells it from the original; totals are in [VERIFIED.md](VERIFIED.md). Entries name the function and what is replaced.

## pscale-exec

| Survivors | Why they survive |
|---|---|
| `Building::whole`: `crew::spreads(plan)` by true | The operators then refuse to be copied, and the query goes on alone. |
| `Operator::split`, `RowCursor::split`: `vec![]` by `vec![]` | The same. |
| `HashAggregate::schema`: an empty schema | Read by nobody: the plan's node has it. |
| `Join::fork`: no `hash_mask` | Only tests of collisions set another mask, and they run alone. |
| `Join::build`: the arithmetic of `slots` and of what they reserve (5) | The code of before, in a file of its own: more or fewer slots find the same rows, and the reservation ends with the query. |
| `Groups::take`: `keeps_once` by false | A constant is then kept once a row: memory, not the answer. |
| `Groups::merge`: `to - from` by `to + from` | Reserves more, given back when the query ends. |
| `Groups::place`: `g < committed` by `<=`; `Groups::group`: `& hash_mask` by `^` | The table compares keys whatever the hash; with `\|` it no longer ends, and the run stops it. |
| `merge`: `m[o] > 0` by `>=` | A group without values adds zero. |
| `parts`: `p < part` by `<=`; `used() < most` by `<=`; `room` | The bound at the very byte; a part's first row noted twice. |
| `Gather`: `bytes > AHEAD / SPARE` by `>=` | The bound at the very byte. |
| `Gather`: `queue.ready()` by false | The race it closes needs two threads between two statements: `HelperJob` holds it as `Whole`. |
| `Task::ready` by true; `Job::wait`: conditions of the wait | The query's thread looks again instead of waiting: time, not the answer. |
| `Job::swap_lowest` by nothing; `fail`: `part < *p` by `<=`; `lay_down`: `p < until` by `<=` | Which worker goes on; a part fails once; a part past the last wanted is put away at the next look. |
| `Pool::observe`: `looks += 1` by `-=`, `Pool::pick`: `helping < most` by `<=`, `Pool::call`: how many are woken | The average is over a power of two and wraps; the bound is held once more where helpers begin; a helper woken for nothing sleeps again. |
| `sort_ties`: `run.len() > 1` by `>=`; `Runs::cut`: `each / SAMPLES` by `%`, `MOST * each` by `+` and `/` | One row is sorted; more rows are looked at: time, not the answer. |
| `Sort::sort_helped`: `idle() > 0` by `>= 0`; the arithmetic of what the order takes (2) | Without an idle core the query's thread takes all steps; the reservation ends with the query. |
| `Join::build`: from how many rows on it looks for idle cores (5), the arithmetic of what the steps take (4) | When helpers are asked for, not what they do; the reservation ends with the build. |
| `Sort::next`: `kept > 0` by `>= 0`; `Taken::step`: the last `<` by `<=` | Nothing is sorted; one more look for a step finds none. |

## pscale-bucket, pscale-sst, pscale-store

| Survivors | Why they survive |
|---|---|
| `sources`: no `first` | It saves a comparison of keys. |
| `Locked`: `post`, its `drop`, the check of a late member | Main's code, moved: held by the tests of members. |
| `Store::shared`, `Store::lock`: how long a thread spins before it sleeps | Time, not the answer. |

## pscale-gateway, pscale-node, pscale-wire

| Survivors | Why they survive |
|---|---|
| `cores::running` by a constant | How busy the test's machine is: its `parse` is tested, and `server-vs-pg.sh mixed` beside other processes shows the effect. |

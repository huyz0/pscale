# The first server: surviving mutants

The mutants `cargo mutants` left alive in `pscale-store`, `pscale-catalog`, `pscale-gateway` and
`pscale-node`, each with why no test tells it from the original (AC-108); totals and method are in
[VERIFIED.md](VERIFIED.md). Each entry is `file:line:column: mutation`. Rows marked OPEN are not
equivalences.

## pscale-store

| Survivors | Why they survive |
|---|---|
| `files.rs:210:47: replace \|\| with && in BucketHost<'a>::append` | Which of two reasons is given when a fold ends because this node no longer leads. |
| `files.rs:83:20: replace < with <= in Store::maintain` | The very instant a round is due. |
| `group.rs:152:13: delete field id from struct Config expression in Store::start`<br>`group.rs:153:13: delete field group from struct Config expression in Store::start` | `Node` sets both for each of its groups. |
| `group.rs:223:24: replace && with \|\| in Store::tick`<br>`group.rs:311:42: replace && with \|\| in Store::outcome` | The log begins no flush while one is under way, so a second call finds none to take. |

## pscale-catalog

| Survivors | Why they survive |
|---|---|
| `database.rs:142:27: replace < with <= in Database::committed` | A version already seen brings the same catalog. |
| `define.rs:323:64: delete - in Database::create_table` | The default of a conversion that cannot fail: columns are limited to 1,600. |
| `key.rs:154:32: replace \| with ^ in float_bits` | The sign bit set is always clear there. |
| `key.rs:161:20: replace > with >= in push_numeric`<br>`key.rs:190:39: replace + with - in push_numeric`<br>`key.rs:193:19: replace < with <= in push_numeric` | Zero returned earlier, and an exponent plus or minus 0x8000 is the same in the 16 bits kept. |
| `key.rs:202:13: replace > with >= in fill_pairs` | At the largest `u64` both loops write the same digits. |
| `key.rs:371:48: replace > with < in take_numeric`<br>`key.rs:371:48: replace > with == in take_numeric`<br>`key.rs:371:48: replace > with >= in take_numeric` | It strips zeros after the point: an equal value. Only tests and benches read a numeric back from a key. |
| `names.rs:60:25: replace > with == in candidate`<br>`names.rs:60:25: replace > with >= in candidate` | A longer join is cut to the same name. |

## pscale-gateway

| Survivors | Why they survive |
|---|---|
| `block.rs:219:55: delete field session from struct Limits expression in Block::txn`<br>`service.rs:72:9: replace Place::number -> u64 with 0`<br>`service.rs:72:9: replace Place::number -> u64 with 1` | Only speed: whether the only session at work syncs on its own thread. |
| `block.rs:445:19: replace < with <= in Block::rollback_to` | An empty range of undone marks, which the next one joins. |
| `command.rs:80:35: replace + with - in Session::command` | A savepoint's name has at most 63 bytes, so its charge differs by less than a quarter. |
| `dml.rs:110:38: replace == with != in Target<'_>::update` | OPEN, not equivalent: an update that keeps its key is noted as a move to the same key, which only takes memory, and one of a key column is not, which only `FOR KEY SHARE` and foreign keys, refused so far, could tell. |
| `dml.rs:221:46: replace != with == in Target<'_>::mode`<br>`dml.rs:98:25: replace != with == in Target<'_>::update`<br>`dml.rs:98:45: replace && with \|\| in Target<'_>::update`<br>`dml.rs:98:70: replace == with != in Target<'_>::update` | OPEN, not equivalent: which of two row locks an update of a key takes. Only `FOR KEY SHARE` and foreign keys, which are refused so far, tell them apart. |
| `dml.rs:168:26: replace && with \|\| in Target<'_>::index` | More entries are locked: those of an index that is not unique, which no other row has, and those that the claim after it takes anyway. |
| `guc/value.rs:223:17: replace \|\| with && in short` | Zero takes the longer way to the same text. |
| `guc/value.rs:233:25: replace < with <= in short` | No power of ten is zero there. |
| `portal.rs:86:5: replace is_plain -> bool with false`<br>`portal.rs:88:25: delete ! in is_plain`<br>`portal.rs:94:37: replace + with * in is_plain`<br>`portal.rs:94:37: replace + with - in is_plain` | A short cut around the parser: without it the statement is parsed and gives the same. |
| `rows.rs:44:21: replace match guard from == 0 && n == batch.len with false in Sender::send`<br>`rows.rs:44:26: replace == with != in Sender::send`<br>`rows.rs:51:31: replace < with <= in Sender::send` | A whole batch goes by a list of all its rows, or its scratch is one longer: the same bytes. |
| `rows.rs:95:80: replace \| with ^ in Scratch::column` | Each bit is set once. |
| `run.rs:122:19: replace > with < in planning`<br>`run.rs:122:19: replace > with == in planning`<br>`run.rs:122:19: replace > with >= in planning`<br>`run.rs:122:24: replace << with >> in planning`<br>`run.rs:182:5: delete ! in is_long`<br>`run.rs:188:48: replace match guard table.id == WRITTEN_ROWS with false in takes_long`<br>`run.rs:188:48: replace match guard table.id == WRITTEN_ROWS with true in takes_long`<br>`run.rs:188:57: replace == with != in takes_long`<br>`run.rs:192:9: delete match arm PhysicalPlan::Filter{input, ..} \| PhysicalPlan::Project{input, ..} \| PhysicalPlan::Limit{input, ..} in takes_long`<br>`source.rs:132:25: delete ! in Chunks::advance` | Whether other sessions' tasks are moved off the thread before long work: speed only. Tests hold the cases that matter, a long plan and a long scan. |
| `run.rs:294:43: replace > with >= in Session::keep_last` | `>=`: a pin that nobody else holds is dropped at once. |

## pscale-node

| Survivors | Why they survive |
|---|---|
| `keys.rs:179:9: replace <impl Keyring for FileKeys>::current_version -> Result<u32, Error> with Ok(1)` | A data directory has one version of each key so far; version 1 is what it answers. |
| `keys.rs:227:22: replace >= with < in <impl Ciphers for MasterKey>::dek` | Bounds a cache of derived keys: only speed and memory differ. |
| `keys.rs:236:9: replace <impl Ciphers for MasterKey>::revoked -> bool with true` | Asked only after `dek` found no key, and a key file yields every key. |
| `keys.rs:43:23: replace match guard e.kind() == io::ErrorKind::PermissionDenied with false in sync_above` | OPEN, not equivalent: a parent directory that this user may not open is passed over. The tests run as root here, who may open all. |
| `node.rs:323:31: replace < with <= in maintain`<br>`node.rs:323:31: replace < with == in maintain`<br>`node.rs:341:35: replace + with - in maintain` | The pace of the idle round of upkeep: when it looks, not what it does. |

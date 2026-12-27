# M2 part: a file is checked before what it replaces goes

Part of [M2](../SPEC.md); owns AC-830..849.

## Serves

NFR-D7 (a file written wrong is found in time), NFR-D1 (no acknowledged commit is lost), NFR-E1 (no request for an idle database), OQ-121 (the decision), OQ-54 and OQ-58 (merges, folds and their order of steps), OQ-95 (commits wait for late merges).

## Delta

A merge's inputs are deleted an hour after its output is installed, and a fold's rows leave memory and the log. Nothing had read the new file by then, so a core or a memory chip that failed while it was written lost rows for good, unnoticed.

- `pscale-sst`: format v6. A database's section has the sum of its entries and ends with a hash of all the rest. `check` reads a finished file from its sealed bytes and compares it with what the writer was given.
- `pscale-fold`: folds and merges check each file before its PUT; a merge compares what it read with each input's sums, and balances. A file that does not pass is not sent or not installed; what follows is in `folder/refuse.rs`.
- `pscale-bucket`: the manifest says whose files did not pass, how often in a row (formats 3 and 4; without such notes its bytes are as before).
- `pscale-txlog`, `pscale-store`: a leader asks another voter to lead. `pscale-node`: `--unchecked-files`.

Not changed: the order of steps (`Flush.tla`). A refused job ends where one that failed before its install does, and a leader that gives way is an `Elect`.
Not covered: a wrong judgement of which row may go; wrong counts of dead rows (OQ-95), which only time a merge; search packs (OQ-72), which are built again from the rows; an input read in part, whose sum says nothing; a range tombstone that changes between its decoding, from a section whose hash was right, and the first sum over it; a bit that flips between the check and the PUT, which the envelope's CRC shows when the file is read.

## Acceptance criteria

- AC-830: One bit flipped anywhere in a section before it is sealed, for each codec, or anywhere in a finished file, and any file cut short: `check` refuses it, or every read of the file answers as if the bit had not flipped.
- AC-831: `check` passes whatever the writer makes: any entries, tombstones, zones, prefixes and options, databases without rows included.
- AC-832: A file whose directory is not the one the writer returned, or whose key was revoked meanwhile, is not passed; the latter is said as a revoked key, not as damage.
- AC-833: Over at least 10,000 folds and merges with one bit flipped each, before sealing, after it, or in an input after it was opened: what is taken reads as without the flip, and none that was flipped after sealing is taken.
- AC-834: A refused fold sends nothing: its rows stay readable and in the log, and the same part is built again. A refused merge replaces nothing: its inputs stay, and what it sent goes as other retired objects do. The node waits 10 s before a refused merge is tried again, then twice as long each time, and makes no request till then.
- AC-835: After three refusals in a row a leader asks another voter to lead, over a real group of three as well. The next leader knows of them from the manifest, does the work, and the notes go.
- AC-836: Where a second node's files are refused too, or nobody takes the lead by the sixth time, the leader stays, commits do not wait for a merge while it fails, and files of that kind are written without compression and head tables. That ends when one written as ever passes, which is tried every six hours. However many files fail on however many nodes, the lead moves once. A plain merge may write 64 times what it reads.
- AC-837: With `--unchecked-files` no file is read again.
- AC-838: The manifest's notes read back, damage to them is refused, there are at most 16, and a manifest without them has the bytes it had before.
- AC-839: The check takes at most 30% of the CPU that the merge takes without it, for the bench's three shapes of rows.
- AC-840: Every planted fault in the check, the sums, the balance and the rules after a refusal fails a test, or has its reason.

## Test plan

AC-830 and AC-833 first: a keyring that flips a bit of what it seals or opens, without the crate knowing. They found three holes in the first check: an index partition's common prefix, a filter partition's last key, and a database section damaged after it was opened, which lost a whole database. AC-834 to AC-836 on the simulated group of `tests/group`, with nodes whose keyring fails for good.

## Request budget

None for a file that passes. A refusal writes the manifest once, which a job that fails does anyhow. It retires the job's objects, and they are deleted as others are. Merges are tried at most once an hour in the end; a fold is tried each minute, and once all is noted that writes nothing.

## Performance budget

A merge with the check against one without, by share of CPU: at most 30% (AC-839; NFR-D7 says why not 10%). A finished file is in memory until its PUT, so the check adds one opened section of each kind to that. Reads: the section's hash is checked by merges and `check`, not by each point read. Ribbon queries take one popcount less than before.

## Risks

- *The check refuses a good file:* merges stop, and then the third refusal moves the lead for nothing. AC-831 is a property test over all options, and `--unchecked-files` is the way out.
- *Memory fills where no node can fold:* writes are refused then (53200) and no row is lost. An operator has to act; the log says so at each try.
- *Older files:* v6 readers refuse v5, as at each version so far. No bucket is kept from before.

## Tasks

M2.180 sums, the section's hash and `check` (AC-830 to AC-832). M2.181 folds and merges use it (AC-833, AC-837, AC-839). M2.182 what follows a refusal (AC-834 to AC-836, AC-838). M2.183 planted faults (AC-840).

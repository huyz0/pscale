# pscale-logstore: notes for agents

- One file set per node for every group; a flush is whole 4 KiB blocks and one `fdatasync` behind
  them: one write, or several if it lends large entries, which may reach the disk in any order. Never write a synced byte again: `SimDisk::new` refuses it, so every test is
  the check.
- A record applies only with its flush's `End`; a reopen starts a new file, which begins with
  `Resume` when it cut a torn tail. Change the format only with the crash sweep
  (`tests/crash.rs`) and the model test (`tests/model.rs`) green; a failing seed becomes a
  named test.
- Records arrive sealed: nothing here may decode or log a payload.
- `benches/logstore.rs` asserts allocations per window; the encode path allocates nothing
  per record (`performance` skill).

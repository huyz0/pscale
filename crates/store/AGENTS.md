# pscale-store: notes for agents

- Nothing under the lock may block, sync or await. A new slow step goes through `blocking`
  with the guard dropped, as `Store::flush` does.
- An acknowledgement comes only from `State::settle`, after `Node::synced`. `StagedDisk::sync`
  must never succeed for a flush nobody synced: `tests/crash.rs` is the check.
- After every node call run `settle`: a missed one leaves a committer asleep for ever.
- `Store::shared` is for engine calls through `&Engine` that leave no trace: no timer moves, nobody
  is woken, and the caller falls back to the exclusive call when it answers `None`.
- A read asks memory and takes the files in one engine call (`Txn::ask`): files taken at another
  moment may miss a part that was dropped between.
- A session is woken through its own `Notify`, whose stored permit makes a wake before the wait
  safe; do not replace it with a broadcast.
- Every wait must end if the store stops: `State::stop` wakes all sessions, and the retry fails.
  A panic with the lock held alone or in a flush stops it too, by whoever locks next (`Store::lock`).

# pscale-store: notes for agents

- Nothing under the lock may block, sync, send or await. A slow step goes through `blocking` with the
  guard dropped, as `Store::flush` does; `Locked` sends when dropped.
- An acknowledgement comes only from `State::settle`, after `Node::synced`. `StagedDisk::sync`
  must never succeed for a flush nobody synced: `tests/crash.rs` checks it.
- A call on the node may move every group: use `State::call`, or `State::of` and then `settle`. A missed
  one leaves a committer asleep.
- `Store::shared` is for `&Engine` calls that leave no trace; the caller asks alone on `None`.
- What rests on a lease asks `Member::is_late` first; `tests/members.rs` stalls leaders to check it.
- A read asks memory and takes the files in one engine call (`Txn::ask`), or a part dropped between
  is missed.
- A session is woken by its own `Notify`, whose permit makes an early wake safe: no broadcast.
- A part that did not hear a `ROLLBACK TO` would commit what it undid: `Remote::holds` is unknown until it
  answers later.
- Every wait must end if the store stops: `State::stop` wakes all, and the retry fails. A panic under
  the lock or in a flush stops it too (`Store::lock`).

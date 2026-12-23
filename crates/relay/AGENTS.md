# pscale-relay: notes for agents

- Layer 7. Knows the wire protocol and `pscale-rpc`, not SQL: tests run it over a stand-in database
  (`tests/common`) on pipes and a paused clock.
- What a client sent is never sent twice. What was not handled comes back from a node that lives; what
  was under way at one that is gone gets `08007`.
- `track.rs` is sans-I/O and reads headers only: a rule about who is owed an answer is tested there.
- Every output message ends in a `Trailer` (`said.rs`); state changes ride on it and count from the
  `ReadyForQuery` that the client was sent.
- The caller runs `serve` and `host` as tasks. Only `apart` spawns: a client passed on runs in its lane.
- Hot path: `Link::up` and `down`, one message each a burst. `benches/relay.rs`.

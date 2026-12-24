# pscale-relay

A client may connect to any node (decision OQ-69). The node it reached asks who it is, finds the node that
serves its database, and runs the session itself or passes bytes both ways over a channel of `pscale-rpc`.

| What happens | What the client sees |
|---|---|
| Another node comes to serve the data, the old one lives | nothing: messages not yet handled come back and go to the new node |
| The same, in a transaction | `40001` at its next statement, then a failed block; nothing if the block has only begun |
| The session's node is lost while the session is idle | nothing: settings and prepared statements go along |
| The same, in a transaction with nothing under way | `40001` at its next statement, unless that is `ROLLBACK`; its settings go back |
| The same, with statements under way | `08007` for each: they may have been done |
| Nobody serves the database | it waits, 30 s at most, then `57P03` |

As in Postgres, a client that closes its connection does not end the statement it sent; one that is reset does.

- **What goes along** is told to the client's node with the `ReadyForQuery` that ends each change, so it
  survives the session's node. Statements are prepared again when they are named, and refused (`0A000`) if they
  return other columns than before. A session takes at most 128 MiB of statements along.
- **Where it runs:** `Nodes::lane` may name another runtime for clients that are passed on. `serve` moves the client there
  and back, by a function that makes its connection anew.
- **Not to be passed on:** a client that asked for it (`Nodes::wants_direct`, `pscale.direct`) is refused with `57P03` by
  a node that does not serve its database, before it is let in, so that libpq tries its next host.
- **Process ids** tell the client's node: 10 bits for its place among the cluster's nodes, 21 for the session. So
  a `CancelRequest` to any node finds its way in at most two steps.

| File | What |
|---|---|
| `front.rs` | the client's side: from login to the end, node after node |
| `client.rs` | what outlives a session's node |
| `line.rs` | what a client's connection must do to be passed on and come back |
| `link.rs` | both directions to a session elsewhere |
| `host.rs` | the session's side |
| `track.rs` | what was sent and has no answer |
| `said.rs` | the messages between the two |

Benchmark, `cargo bench -p pscale-relay`, all on one thread over pipes in memory, so without TLS and the kernel
(provisional): a query and its answer 1.1 µs at the session's own node and 2.8 µs passed on; of 100 in one burst
0.15 µs and 0.41 µs each.

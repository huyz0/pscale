# pscale-rpc

What the nodes of a cluster say to each other (decision OQ-69). It knows nothing of what it carries.

- **Two connections for each pair of nodes and direction,** both dialled by the side that speaks first on
  them: one for messages that may be lost (Raft, the commit protocol), one for channels. So a large
  scan never delays a heartbeat. A lane is one more for channels, whose tasks run on a runtime that the caller
  names: a thread that does all of a client's work there wakes no other.
- **Who sends writes,** up to 64 KiB, if the socket takes it: a task woken only for that costs more than the write. What is
  left, the connection's own task writes, up to 512 KiB before others get a turn.
- **A message** is dropped when its connection is down or 32 MiB already wait. One over 64 KiB goes in several
  frames.
- **A channel** is messages both ways, in order, until a side lets go or the connection breaks; then both
  sides know, and nothing is sent again. Each side may be 256 KiB ahead of the other. A frame costs its payload
  and nine bytes. A request is a channel with one message each way.
- **Silence:** each side says something every 2.5 s; a peer that says or takes nothing for 10 s is gone.
- **Who gets in:** TLS 1.3 with a certificate of the cluster's authority on both sides, naming
  `node-<id>.pscale.internal`; then a greeting with the node's id and a secret of the cluster. A
  refused peer is told why.

| File | What |
|---|---|
| `frame.rs`, `greeting.rs` | the bytes |
| `conn.rs` | one connection's rules, without I/O |
| `channel.rs` | the async handle of a channel |
| `drive.rs` | the loops that read, write and notice silence |
| `network.rs` | the connections to all peers |
| `tls.rs` | TCP and certificates |

Benchmarks, `cargo bench -p pscale-rpc`, both ends on one thread over a pipe in memory, so without TLS and the
kernel (provisional): a request of 100 bytes and its answer 2.3 µs, with a channel of its own 2.9 µs; of
100 KB 29 µs (6.5 GiB/s); a message of 200 bytes 1.2 µs, of 256 KiB 36 µs.

Mutation testing (281 mutants, 2026-12-22): 8 are left. Four change only how often a buffer grows or is kept
(`KEPT`, `COPIED`, two `reserve`s), one copies the payloads that would be shared (`<= COPIED`), and
two are in `Tls::fips`, true only in a build with the `fips` feature. The eighth, the time of one handshake, has a test since.

# pscale-crypto: notes for agents

- The only pscale crate that may depend on aws-lc-rs (OQ-42, `scripts/check-rust.py`). Every
  security function anywhere in pscale calls this crate; never add another crypto crate.
- Approved algorithms only (OQ-42 rule 5). A new primitive gets a known-answer test from a
  published vector, written as hex, never computed by the code under test.
- No key byte reaches `Debug`, a log or an error. Nonces are derived by the caller from
  security.md §3.2; a (key, nonce) pair is never reused.

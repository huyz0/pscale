# pscale-clock

The hybrid logical clock (HLC) and its timestamp.

- `Timestamp` is one `u64`: microseconds since 2025-01-01T00:00Z in the high 54 bits, a 10-bit
  logical counter in the low bits. Integer order is HLC order, so storage compares it as a plain
  `u64` (`as_u64`, `from_u64`) and needs no dependency on this crate.
- `Hlc` reads physical time through `pscale-sim`'s `Clock`, so the simulator drives it. Every
  `now()` is strictly above the last; `raise_floor` lifts it above a timestamp a new leader must
  not go below; `observe` takes a remote timestamp and refuses one more than `max_offset` ahead.

Design: [acid](../../docs/design/acid.md) §4.1, [decisions](../../docs/decisions.md) OQ-7, OQ-44.

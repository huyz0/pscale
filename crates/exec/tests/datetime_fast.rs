//! The ISO fast paths of date and timestamp input against the full port
//! of `DecodeDateTime`: a leading space keeps an input off the fast path
//! and changes nothing else, so both must agree on every value.

use pscale_exec::scalar::Style;
use pscale_exec::scalar::datetime::{DateOrder, DateOutput, DateStyle, date_in, timestamp_in};
use pscale_exec::testgen::Rng;

fn styles() -> [Style; 3] {
    [DateOrder::Mdy, DateOrder::Dmy, DateOrder::Ymd].map(|order| {
        DateStyle {
            output: DateOutput::Iso,
            order,
        }
        .into()
    })
}

fn same<T: PartialEq + std::fmt::Debug>(
    s: &str,
    f: impl Fn(&[u8], &Style) -> Result<T, pscale_exec::error::ExecError>,
) {
    for style in styles() {
        let fast = f(s.as_bytes(), &style).map_err(|e| e.state);
        let slow = f(format!(" {s}").as_bytes(), &style).map_err(|e| e.state);
        assert_eq!(fast, slow, "{s:?} under {style:?}");
    }
}

#[test]
fn iso_fast_paths_match_the_decoder() {
    let mut rng = Rng::new(7);
    for _ in 0..20_000 {
        let y = rng.pick(&[0, 1, 4, 99, 100, 1900, 1999, 2000, 2024, 9999]) + rng.below(3) as i32;
        let (m, d) = (rng.below(14), rng.below(33));
        let date = format!("{y:04}-{m:02}-{d:02}");
        same(&date, |b, st| date_in(b, st, None));
        let (h, mi, sec) = (rng.below(26), rng.below(62), rng.below(62));
        let frac = rng.pick(&["", ".", ".5", ".123456", ".1234567", ".000001", "x"]);
        let sep = rng.pick(&[" ", "T", "t"]);
        let ts = format!("{date}{sep}{h:02}:{mi:02}:{sec:02}{frac}");
        same(&ts, |b, st| timestamp_in(b, st, None));
    }
}

use super::lines::{Line, Lines};

/// Small numbers without a pattern (xorshift).
struct Draw(u64);

impl Draw {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }
}

/// The lines of `input`, or what is wrong, each with its number. `more` says how many bytes come
/// next, or `None` that the rest does.
fn lines(
    csv: Option<(u8, u8)>,
    input: &[u8],
    mut more: impl FnMut() -> Option<usize>,
) -> Vec<(u64, String)> {
    let mut lines = Lines::new(csv);
    let (mut from, mut to, mut all) = (0, 0, Vec::new());
    loop {
        let next = lines.next(&input[from..to], to == input.len());
        let line = |len: usize| String::from_utf8_lossy(&input[from..from + len]).into_owned();
        match next {
            Ok(Line::Partial) => to = more().map_or(input.len(), |n| (to + n).min(input.len())),
            Ok(Line::Whole(len, next)) => {
                all.push((lines.number, line(len)));
                from += next;
                lines.pass();
            }
            Ok(Line::Last(len)) => {
                all.push((lines.number, line(len)));
                return all;
            }
            Err(e) => {
                all.push((lines.number, format!("{e:?}")));
                return all;
            }
        }
    }
}

#[test]
fn lines_are_the_same_however_they_are_cut() {
    const PIECES: [&str; 12] = [
        "a", "\\", ".", "\n", "\r", "\r\n", "\\.\n", "\\.\r\n", "\"", "\"\"", ",", "'",
    ];
    let mut draw = Draw(0x9E37_79B9_7F4A_7C15);
    let mut ended = 0;
    for _ in 0..20_000 {
        let n = draw.below(12);
        let input: String = (0..n).map(|_| PIECES[draw.below(PIECES.len())]).collect();
        for csv in [
            None,
            Some((b'"', b'"')),
            Some((b'"', b'\\')),
            Some((b'\'', b'"')),
        ] {
            let whole = lines(csv, input.as_bytes(), || None);
            ended += usize::from(whole.len() > 2);
            let by_one = lines(csv, input.as_bytes(), || Some(1));
            assert_eq!(by_one, whole, "{input:?} {csv:?}");
            let cut = lines(csv, input.as_bytes(), || Some(1 + draw.below(4)));
            assert_eq!(cut, whole, "{input:?} {csv:?}");
        }
    }
    assert!(ended > 10_000, "few have several lines: {ended}");
}

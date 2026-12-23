//! How an `inet` and a `cidr` are printed: a port of Postgres's
//! `inet_net_ntop.c` and `inet_cidr_ntop.c`.

use super::net::Net;

impl Net {
    /// The address alone.
    #[inline]
    pub(crate) fn host_text(self) -> Line {
        let mut line = Line::new();
        self.host(&mut line);
        line
    }

    #[inline]
    fn host(self, line: &mut Line) {
        let o = self.addr.to_be_bytes();
        match self.v6 {
            false => line.dotted([o[0], o[1], o[2], o[3]]),
            true => v6_out(o, line),
        }
    }

    /// As `inet_out` prints it, or `cidr_out`: `always` with its bits.
    pub fn write(self, always: bool, out: &mut String) {
        out.push_str(self.text(always).text());
    }

    /// What [`Net::write`] appends.
    #[inline]
    pub(crate) fn text(self, always: bool) -> Line {
        let mut line = Line::new();
        self.host(&mut line);
        if always || self.bits != self.width() {
            line.bits(self.bits);
        }
        line
    }

    /// `abbrev(cidr)`: without the bytes after the network's.
    pub(crate) fn short_text(self) -> Line {
        let mut line = Line::new();
        let (o, _) = self.network().octets();
        if self.v6 {
            v6_short(&o, self.bits, &mut line);
        } else {
            let n = usize::from(self.bits.div_ceil(8)).max(1);
            for (i, b) in o[..n].iter().enumerate() {
                if i > 0 {
                    line.push(b'.');
                }
                line.decimal(*b);
            }
            line.bits(self.bits);
        }
        line
    }
}

/// An address on its way to a string, which is shorter than this.
pub(crate) struct Line {
    b: [u8; 64],
    n: usize,
}

impl Line {
    fn new() -> Line {
        Line { b: [0; 64], n: 0 }
    }

    #[inline]
    fn push(&mut self, c: u8) {
        self.b[self.n % 64] = c;
        self.n += 1;
    }

    #[inline]
    fn decimal(&mut self, v: u8) {
        if v > 99 {
            self.push(b'0' + v / 100);
        }
        if v > 9 {
            self.push(b'0' + v / 10 % 10);
        }
        self.push(b'0' + v % 10);
    }

    /// Without leading zeros.
    #[inline]
    fn hex(&mut self, v: u16) {
        let digits = (16 - (v | 1).leading_zeros()).div_ceil(4);
        for i in (0..digits).rev() {
            self.push(b"0123456789abcdef"[usize::from(v >> (4 * i) & 15)]);
        }
    }

    fn dotted(&mut self, o: [u8; 4]) {
        self.decimal(o[0]);
        for b in &o[1..] {
            self.push(b'.');
            self.decimal(*b);
        }
    }

    fn bits(&mut self, n: u8) {
        self.push(b'/');
        self.decimal(n);
    }

    /// What was written.
    #[inline]
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.b[..self.n]
    }

    fn text(&self) -> &str {
        std::str::from_utf8(self.bytes()).unwrap_or_default()
    }
}

/// The longest run of zeros in `words`, the first of those: where it
/// begins, and how long it is.
fn zeros(words: &[u16]) -> (usize, usize) {
    let (mut best, mut run) = ((0, 0), 0);
    for (i, w) in words.iter().enumerate() {
        run = if *w == 0 { run + 1 } else { 0 };
        if run > best.1 {
            best = (i + 1 - run, run);
        }
    }
    best
}

/// The run `inet_cidr_ntop_ipv6` leaves out: a shorter one that comes after
/// the longest so far is not forgotten, and the next zeros are added to it.
/// So some networks are shown wrong, here as there.
fn zeros_added(words: &[u16]) -> (usize, usize) {
    let (mut best, mut run) = ((0, 0), (0, 0));
    for (i, w) in words.iter().enumerate() {
        if *w == 0 {
            if run.1 == 0 {
                run.0 = i;
            }
            run.1 += 1;
        } else if run.1 > best.1 {
            best = run;
            run.1 = 0;
        }
    }
    if run.1 > best.1 { run } else { best }
}

fn words(o: [u8; 16]) -> [u16; 8] {
    std::array::from_fn(|i| u16::from_be_bytes([o[2 * i], o[2 * i + 1]]))
}

/// `inet_net_ntop_ipv6`, without the bits.
fn v6_out(o: [u8; 16], out: &mut Line) {
    let words = words(o);
    let (from, len) = match zeros(&words) {
        (_, 1) => (0, 0),
        run => run,
    };
    let v4 = from == 0
        && match len {
            6 => true,
            7 => words[7] != 1,
            5 => words[5] == 0xFFFF,
            _ => false,
        };
    for (i, w) in words.iter().enumerate() {
        if (from..from + len).contains(&i) {
            if i == from {
                out.push(b':');
            }
            continue;
        }
        if i != 0 {
            out.push(b':');
        }
        if i == 6 && v4 {
            return out.dotted([o[12], o[13], o[14], o[15]]);
        }
        out.hex(*w);
    }
    if len > 0 && from + len == 8 {
        out.push(b':');
    }
}

/// `inet_cidr_ntop_ipv6`.
fn v6_short(o: &[u8; 16], bits: u8, out: &mut Line) {
    if bits == 0 {
        out.push(b':');
        out.push(b':');
        return out.bits(0);
    }
    let shown = usize::from(bits.div_ceil(16)).max(2);
    let words = words(*o);
    let (from, len) = zeros_added(&words[..shown]);
    let v4 = len != shown
        && from == 0
        && match len {
            6 => true,
            5 => words[5] == 0xFFFF,
            7 => o[14] != 0 && o[15] != 1,
            _ => false,
        };
    for p in 0..shown {
        if (from..from + len).contains(&p) {
            if p == from {
                out.push(b':');
            }
            if p == shown - 1 {
                out.push(b':');
            }
        } else if v4 && p > 5 {
            out.push(if p == 6 { b':' } else { b'.' });
            out.decimal(o[2 * p]);
            // The last byte is left out if it is not the network's.
            if p != 7 || bits > 120 {
                out.push(b'.');
                out.decimal(o[2 * p + 1]);
            }
        } else {
            if out.n > 0 {
                out.push(b':');
            }
            out.hex(words[p]);
        }
    }
    out.bits(bits);
}

//! libpq's protocol trace format (`fe-trace.c`, regress mode), both ways:
//! frontend lines encoded back into messages and backend messages rendered
//! as lines.

use pscale_wire::testkit::message;

/// Reads one trace line's fields, as `fe-trace.c` wrote them.
struct Fields<'a>(&'a str);

impl<'a> Fields<'a> {
    fn token(&mut self) -> &'a str {
        let s = self.0.trim_start_matches(' ');
        let end = s.find(' ').unwrap_or(s.len());
        self.0 = &s[end..];
        &s[..end]
    }

    fn string(&mut self, out: &mut Vec<u8>) {
        let s = self.0.trim_start_matches(' ');
        assert!(s.starts_with('"'), "a string at {s:?}");
        // Trace strings hold no `"` followed by a space or the line's end.
        let end = (1..s.len())
            .find(|&i| s.as_bytes()[i] == b'"' && (i + 1 == s.len() || s.as_bytes()[i + 1] == b' '))
            .expect("a closed string");
        out.extend_from_slice(&s.as_bytes()[1..end]);
        out.push(0);
        self.0 = &s[end + 1..];
    }

    fn byte(&mut self, out: &mut Vec<u8>) {
        let t = self.token();
        assert_eq!(t.len(), 1, "a byte at {t:?}");
        out.push(t.as_bytes()[0]);
    }

    fn int(&mut self) -> i64 {
        match self.token() {
            // An OID libpq hides in regress mode: 0 lets the engine infer it.
            "NNNN" => 0,
            t => t.parse().expect("an integer"),
        }
    }

    fn i16(&mut self, out: &mut Vec<u8>) -> i16 {
        let v = self.int() as i16;
        out.extend_from_slice(&v.to_be_bytes());
        v
    }

    fn i32(&mut self, out: &mut Vec<u8>) -> i32 {
        let v = self.int() as i32;
        out.extend_from_slice(&v.to_be_bytes());
        v
    }

    fn nchar(&mut self, len: usize, out: &mut Vec<u8>) {
        let s = self.0.trim_start_matches(' ');
        assert!(s.starts_with('\''), "a value at {s:?}");
        let b = s.as_bytes();
        let (mut i, start) = (1, out.len());
        while out.len() - start < len {
            if b[i] == b'\\' && b[i + 1] == b'x' {
                let hex = std::str::from_utf8(&b[i + 2..i + 4]).expect("hex");
                out.push(u8::from_str_radix(hex, 16).expect("hex"));
                i += 4;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        assert_eq!(b[i], b'\'');
        self.0 = &s[i + 1..];
    }
}

/// One frontend trace line as the message libpq sent.
pub fn encode(line: &str) -> Vec<u8> {
    let mut cols = line.splitn(4, '\t');
    let (_, len, name) = (cols.next(), cols.next().expect("a length"), cols.next());
    let mut f = Fields(cols.next().unwrap_or(""));
    let mut b = Vec::new();
    let tag = match name.expect("a name") {
        "Query" => {
            f.string(&mut b);
            b'Q'
        }
        "Parse" => {
            f.string(&mut b);
            f.string(&mut b);
            for _ in 0..f.i16(&mut b) {
                f.i32(&mut b);
            }
            b'P'
        }
        "Bind" => {
            f.string(&mut b);
            f.string(&mut b);
            for _ in 0..f.i16(&mut b) {
                f.i16(&mut b);
            }
            for _ in 0..f.i16(&mut b) {
                let n = f.i32(&mut b);
                if n >= 0 {
                    f.nchar(n as usize, &mut b);
                }
            }
            for _ in 0..f.i16(&mut b) {
                f.i16(&mut b);
            }
            b'B'
        }
        "Describe" | "Close" => {
            f.byte(&mut b);
            f.string(&mut b);
            if name == Some("Describe") { b'D' } else { b'C' }
        }
        "Execute" => {
            f.string(&mut b);
            f.i32(&mut b);
            b'E'
        }
        "Sync" => b'S',
        "Flush" => b'H',
        "Terminate" => b'X',
        other => panic!("no encoding for frontend {other}"),
    };
    assert_eq!(f.0.trim(), "", "{line}: fields left over");
    let m = message(tag, &b);
    // Lines written here rather than by libpq may leave the length as `?`.
    if len != "?" {
        assert_eq!(len, (m.len() - 1).to_string(), "{line}: length");
    }
    m
}

/// Renders backend messages as `fe-trace.c` does in regress mode.
struct Render<'a> {
    body: &'a [u8],
    at: usize,
    line: String,
}

impl Render<'_> {
    fn byte(&mut self) -> u8 {
        let c = self.body[self.at];
        self.at += 1;
        if c.is_ascii_graphic() || c == b' ' {
            self.line.push(' ');
            self.line.push(c as char);
        } else {
            self.line.push_str(&format!(" \\x{c:02x}"));
        }
        c
    }

    /// libpq reads an Int16 as unsigned: a typlen of -1 shows as 65535.
    fn i16(&mut self) -> u16 {
        let v = u16::from_be_bytes([self.body[self.at], self.body[self.at + 1]]);
        self.at += 2;
        self.line.push_str(&format!(" {v}"));
        v
    }

    fn i32(&mut self, hide: bool) -> i32 {
        let b = &self.body[self.at..self.at + 4];
        let v = i32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        self.at += 4;
        if hide {
            self.line.push_str(" NNNN");
        } else {
            self.line.push_str(&format!(" {v}"));
        }
        v
    }

    fn string(&mut self, hide: bool) {
        let n = self.body[self.at..]
            .iter()
            .position(|&c| c == 0)
            .expect("a NUL");
        let s = String::from_utf8_lossy(&self.body[self.at..self.at + n]);
        self.line.push_str(&if hide {
            " \"SSSS\"".into()
        } else {
            format!(" \"{s}\"")
        });
        self.at += n + 1;
    }

    fn nchar(&mut self, len: usize) {
        self.line.push_str(" '");
        for &c in &self.body[self.at..self.at + len] {
            if c.is_ascii_graphic() || c == b' ' {
                self.line.push(c as char);
            } else {
                self.line.push_str(&format!("\\x{c:02x}"));
            }
        }
        self.line.push('\'');
        self.at += len;
    }
}

pub fn render(tag: u8, body: &[u8]) -> String {
    let name = match tag {
        b'1' => "ParseComplete",
        b'2' => "BindComplete",
        b'3' => "CloseComplete",
        b'n' => "NoData",
        b's' => "PortalSuspended",
        b'I' => "EmptyQueryResponse",
        b'C' => "CommandComplete",
        b'Z' => "ReadyForQuery",
        b'E' => "ErrorResponse",
        b'N' => "NoticeResponse",
        b'T' => "RowDescription",
        b't' => "ParameterDescription",
        b'D' => "DataRow",
        other => panic!("no rendering for backend {:?}", other as char),
    };
    let len = if matches!(tag, b'E' | b'N') {
        "NN".to_owned()
    } else {
        (body.len() + 4).to_string()
    };
    let mut r = Render {
        body,
        at: 0,
        line: format!("B\t{len}\t{name}"),
    };
    if !body.is_empty() {
        r.line.push('\t');
    }
    match tag {
        b'C' => r.string(false),
        b'Z' => {
            r.byte();
        }
        b'E' | b'N' => loop {
            let field = r.byte();
            if field == 0 {
                break;
            }
            r.string(matches!(field, b'F' | b'L' | b'R'));
        },
        b'T' => {
            for _ in 0..r.i16() {
                r.string(false);
                r.i32(true);
                r.i16();
                r.i32(true);
                r.i16();
                r.i32(false);
                r.i16();
            }
        }
        b't' => {
            for _ in 0..r.i16() {
                r.i32(true);
            }
        }
        b'D' => {
            for _ in 0..r.i16() {
                let n = r.i32(false);
                if n >= 0 {
                    r.nchar(n as usize);
                }
            }
        }
        _ => {}
    }
    assert_eq!(r.at, body.len(), "{}: bytes left over", r.line);
    r.line
}

/// The source-location fields the wire does not send.
pub fn strip(line: &str) -> String {
    line.replace(" F \"SSSS\" L \"SSSS\" R \"SSSS\"", "")
}

//! A result larger than memory on its way to a client. Alone in its process: it counts what all
//! of it allocates.

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use client::Client;
use pscale_gateway::Settings;
use server::start;

/// Counts what is allocated.
struct Counting;

static HELD: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

#[allow(unsafe_code)]
// SAFETY: every call is passed to the system's allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let held = HELD.fetch_add(layout.size(), Relaxed) + layout.size();
        PEAK.fetch_max(held, Relaxed);
        // SAFETY: the caller's promise is the one `System` asks for.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size(), Relaxed);
        // SAFETY: as above.
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// The most that `f` holds beyond what is held before it, or if that is more, after it: what stays is
/// the table's.
fn beyond(f: impl FnOnce()) -> usize {
    let before = HELD.load(Relaxed);
    PEAK.store(before, Relaxed);
    f();
    let after = HELD.load(Relaxed);
    PEAK.load(Relaxed).saturating_sub(before.max(after))
}

/// Reads all that `sql` answers, a little at a time; returns how many bytes came.
fn drain(c: &mut Client, sql: &str) -> usize {
    c.send(b'Q', format!("{sql}\0").as_bytes());
    let mut bytes = 0;
    while let Some((tag, body)) = c.message() {
        bytes += body.len();
        assert_ne!(tag, b'E', "{}", String::from_utf8_lossy(&body));
        if tag == b'Z' {
            break;
        }
    }
    bytes
}

/// Sends `part` so many `times` to a `COPY` into `t`; returns what it answers.
fn load(c: &mut Client, sql: &str, part: &[u8], times: usize) -> String {
    c.send(b'Q', format!("{sql}\0").as_bytes());
    assert_eq!(c.message().expect("an answer").0, b'G');
    for _ in 0..times {
        c.send(b'd', part);
    }
    c.send(b'c', b"");
    c.until_ready().remove(0)
}

/// 1 GiB of rows as a query's answer and by `COPY`, and 200 MiB by one `COPY` into a table, near what a
/// transaction may write; then rows without an end, and one of which much is made.
#[test]
fn what_is_larger_than_memory_streams() {
    let server = start(Settings::default());
    let mut c = Client::login(&server.addr, &[("database", "o")]).unwrap();
    c.query("create table t (a int primary key, b text)");
    let long = "x".repeat(4_096);
    let rows: Vec<String> = (0..512).map(|i| format!("({i}, '{long}')")).collect();
    c.query(&format!("insert into t values {}", rows.join(",")));
    for sql in [
        "select x.b from t x, t y",
        "copy (select x.b from t x, t y) to stdout",
        "copy (select x.b from t x, t y) to stdout (format binary)",
    ] {
        let mut bytes = 0;
        let more = beyond(|| bytes = drain(&mut c, sql));
        assert!(bytes >= 1 << 30, "{bytes} bytes");
        assert!(more < 64 << 20, "{sql}: {} MiB held", more >> 20);
    }

    c.query("create table u (a int, b text, c int default 7)");
    let part = format!("1\t{long}\n").repeat(16);
    for columns in ["a, b, c", "a, b"] {
        let part = match columns {
            "a, b" => part.clone(),
            _ => part.replace('\n', "\t7\n"),
        };
        let sql = format!("copy u ({columns}) from stdin");
        // What the commit takes is the log's.
        c.query("begin");
        let more = beyond(|| {
            assert_eq!(
                load(&mut c, &sql, part.as_bytes(), 3_200),
                "done COPY 51200"
            )
        });
        assert!(more < 64 << 20, "{sql}: {} MiB held", more >> 20);
        c.query("rollback");
        // As much as a statement may keep would have room for ten such lines.
        let part = [b'x'; 64 << 10];
        let mut said = String::new();
        let more = beyond(|| said = load(&mut c, &sql, &part, 400));
        assert!(said.contains("C 54000 | M row is too big"), "{said}");
        assert!(more < 64 << 20, "{sql}: {} MiB held", more >> 20);
    }
    let columns: Vec<String> = (0..60).map(|i| format!("c{i} char(10485760)")).collect();
    c.query(&format!(
        "create table wide (a int, {})",
        columns.join(", ")
    ));
    // One value of 512 MiB, by its length.
    let mut binary = b"PGCOPY\n\xff\r\n\0\0\0\0\0\0\0\0\0\0\x01\x20\0\0\0".to_vec();
    binary.resize(64 << 10, b'x');
    let quoted = [b"\"", &[b'x'; 64 << 10][1..]].concat();
    let short = ["y"; 60].join("\t") + "\n";
    let names = (0..60)
        .map(|i| format!("c{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    for (sql, part, times) in [
        ("copy u (b) from stdin (format binary)", &binary[..], 400),
        ("copy u (b) from stdin (format csv)", &quoted, 401),
        (
            &format!("copy wide ({names}) from stdin"),
            short.as_bytes(),
            1,
        ),
        (
            &format!("copy wide ({names}) from stdin where a = 1"),
            short.as_bytes(),
            1,
        ),
    ] {
        let mut said = String::new();
        let more = beyond(|| said = load(&mut c, sql, part, times));
        assert!(said.contains("C 54000 | M row is too big"), "{sql}: {said}");
        assert!(more < 64 << 20, "{sql}: {} MiB held", more >> 20);
    }
}

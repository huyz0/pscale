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

/// 1 GiB of rows, read a little at a time.
#[test]
fn a_result_larger_than_memory_streams() {
    let server = start(Settings::default());
    let mut c = Client::login(&server.addr, &[("database", "o")]).unwrap();
    c.query("create table t (a int primary key, b text)");
    let long = "x".repeat(4_096);
    let rows: Vec<String> = (0..512).map(|i| format!("({i}, '{long}')")).collect();
    c.query(&format!("insert into t values {}", rows.join(",")));
    let before = HELD.load(Relaxed);
    PEAK.store(before, Relaxed);
    c.send(b'Q', b"select x.b from t x, t y\0");
    let mut bytes = 0;
    while let Some((tag, body)) = c.message() {
        bytes += body.len();
        assert_ne!(tag, b'E', "{}", String::from_utf8_lossy(&body));
        if tag == b'Z' {
            break;
        }
    }
    assert!(bytes >= 1 << 30, "{bytes} bytes");
    let more = PEAK.load(Relaxed).saturating_sub(before);
    assert!(more < 64 << 20, "{} MiB held", more >> 20);
}

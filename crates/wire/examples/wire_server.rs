//! A Postgres server over the test engine, for psql, pgbench and drivers:
//! `cargo run -p pscale-wire --features testkit --example wire_server -- 127.0.0.1:54321`.
//! Role `postgres`, password `secret`, database `postgres`; it answers the
//! statements the oracle conversations send (`SELECT 1`, `BEGIN`, ...).

use std::io::Write;

use pscale_wire::Server;
use pscale_wire::testkit::ScriptService;
use tokio::net::TcpListener;

fn main() -> std::io::Result<()> {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:54321".into());
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let listener = TcpListener::bind(&addr).await?;
        writeln!(std::io::stdout(), "listening on {}", listener.local_addr()?)?;
        Server::new(ScriptService::new(&[("postgres", "secret")]))
            .run(listener)
            .await
    })
}

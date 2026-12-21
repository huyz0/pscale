//! A Postgres server over a test engine, for psql, pgbench and drivers:
//! `cargo run -p pscale-wire --features testkit --example wire_server -- 127.0.0.1:54321`.
//! Role `postgres`, password `secret`, database `postgres`; it answers the
//! statements the oracle conversations send (`SELECT 1`, `BEGIN`, ...). With
//! `pipeline` as the second argument it runs the engine for Postgres's
//! `libpq_pipeline` program instead (`scripts/pg-tests.sh`).

use std::io::Write;

use pscale_wire::Server;
use pscale_wire::testkit::{PipelineService, ScriptService};
use tokio::net::TcpListener;

fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let addr = args.next().unwrap_or_else(|| "127.0.0.1:54321".into());
    let pipeline = args.next().as_deref() == Some("pipeline");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let listener = TcpListener::bind(&addr).await?;
        writeln!(std::io::stdout(), "listening on {}", listener.local_addr()?)?;
        if pipeline {
            Server::new(PipelineService::default()).run(listener).await;
        } else {
            Server::new(ScriptService::new(&[("postgres", "secret")]))
                .run(listener)
                .await;
        }
        Ok(())
    })
}

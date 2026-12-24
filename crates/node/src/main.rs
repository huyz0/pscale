//! The `pscale` binary: reads its command line, starts a node and serves until it is killed.

use std::io::Write;
use std::process::ExitCode;

use pscale_node::{Args, Config, Error, Node, USAGE, runtime_of};

#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

fn main() -> ExitCode {
    let env = |name: &str| std::env::var(name).ok();
    let read = |file: &str| std::fs::read_to_string(file);
    let config = match Args::parse(std::env::args().skip(1), env, read) {
        Ok(Args::Run(c)) => *c,
        Ok(Args::Help) => {
            let _ = std::io::stdout().write_all(USAGE.as_bytes());
            return ExitCode::SUCCESS;
        }
        Err(e) => return fail(2, &e),
    };
    match serve(config) {
        Ok(e) => fail(1, &e.to_string()),
        Err(e) => fail(1, &e.to_string()),
    }
}

fn fail(code: u8, why: &str) -> ExitCode {
    let _ = writeln!(std::io::stderr(), "pscale: {why}");
    ExitCode::from(code)
}

/// Serves until the store stops; returns why.
fn serve(config: Config) -> Result<Error, Error> {
    let rt = runtime_of(config.threads, config.sql.max_connections)?;
    let why = rt.block_on(async {
        let node = Node::start(config).await?;
        let _ = writeln!(std::io::stdout(), "listening on {}", node.address());
        Ok(node.stopped().await)
    });
    // Sessions waiting on a store that stopped never end by themselves.
    rt.shutdown_background();
    why
}

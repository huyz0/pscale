//! A foreign key holds whatever sessions at each level do at once.

#[path = "support/altered.rs"]
#[allow(dead_code)]
mod altered;
#[path = "support/client.rs"]
mod client;
#[path = "support/referring.rs"]
mod referring;
#[path = "support/server.rs"]
mod server;

use client::Client;

#[test]
fn no_reference_is_broken() {
    let server = server::start(pscale_gateway::Settings::default());
    let login = |_| Client::login(&server.addr, &[("database", "o")]).unwrap();
    referring::no_reference_is_broken((0..6).map(login).collect(), ["", ""], 60);
}

//! Definitions among random writers (AC-94).

#[path = "support/client.rs"]
mod client;
#[path = "support/ddl.rs"]
mod ddl;
#[path = "support/server.rs"]
mod server;

const LEVELS: &[&str] = &["read committed", "repeatable read", "serializable"];

fn start() -> (String, server::Running) {
    let server = server::start(pscale_gateway::Settings::default());
    (server.addr.clone(), server)
}

#[test]
fn an_index_made_among_writers_holds_exactly_the_tables_rows() {
    ddl::an_index_made_among_writers_holds_exactly_the_tables_rows(LEVELS, start);
}

#[test]
fn a_table_replaced_by_one_commit_is_never_missing_or_empty() {
    ddl::a_table_replaced_by_one_commit_is_never_missing_or_empty(start);
}

#[test]
fn of_those_who_create_one_name_one_does() {
    ddl::of_those_who_create_one_name_one_does(&[], start);
}

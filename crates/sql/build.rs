//! Compiles the C shims in `csrc/`, which link against libpg_query from `pg_query`:
//! `scan.c` (the scanner under a setting) and `parse.c` with `pack.c` (the parser with a
//! linear-time protobuf packer), the last compiling libpg_query's own message builder from
//! `pg_query`'s sources.

use std::path::PathBuf;

/// The `pg_query` this crate pins; its sources hold libpg_query.
const PG_QUERY: &str = "pg_query-6.2.1";

/// libpg_query's directory inside `pg_query`'s sources: beside this crate in a vendored tree,
/// else in Cargo's registry.
fn libpg_query() -> PathBuf {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets it"));
    let mut roots = vec![manifest.join("../../vendor")];
    let home = std::env::var("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|_| std::env::var("HOME").map(|h| PathBuf::from(h).join(".cargo")));
    if let Ok(home) = home
        && let Ok(dirs) = std::fs::read_dir(home.join("registry/src"))
    {
        roots.extend(dirs.filter_map(|d| d.ok().map(|d| d.path())));
    }
    roots
        .iter()
        .map(|r| r.join(PG_QUERY).join("libpg_query"))
        .find(|p| p.join("src/pg_query_outfuncs_protobuf.c").is_file())
        .unwrap_or_else(|| panic!("{PG_QUERY}'s sources not found under {roots:?}"))
}

fn main() {
    for f in ["csrc/scan.c", "csrc/parse.c", "csrc/pack.c"] {
        println!("cargo::rerun-if-changed={f}");
    }
    cc::Build::new()
        .file("csrc/scan.c")
        .compile("pscale_sql_scan");
    let lib = libpg_query();
    let mut b = cc::Build::new();
    // As `pg_query`'s own build: debug builds check Postgres's assertions.
    if std::env::var("PROFILE").as_deref() == Ok("debug")
        || std::env::var("DEBUG").as_deref() == Ok("1")
    {
        b.define("USE_ASSERT_CHECKING", None);
    }
    b.file("csrc/parse.c")
        .file("csrc/pack.c")
        .include(&lib)
        .include(lib.join("vendor"))
        .include(lib.join("src/postgres/include"))
        .include(lib.join("src/include"))
        .include(lib.join("src"))
        .warnings(false)
        .compile("pscale_sql_parse");
}

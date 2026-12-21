//! Compiles the one C shim, `csrc/scan.c`, which links against libpg_query from `pg_query`.

fn main() {
    println!("cargo::rerun-if-changed=csrc/scan.c");
    cc::Build::new()
        .file("csrc/scan.c")
        .compile("pscale_sql_scan");
}

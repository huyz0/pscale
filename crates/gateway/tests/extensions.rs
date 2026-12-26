//! What extensions have stays usable, and a dump of it whole, whatever becomes of the schema that it
//! is in (AC-449).

#[path = "support/client.rs"]
mod client;
#[path = "support/server.rs"]
mod server;

use client::Client;

/// The rows of `sql`, or that it was done.
fn run(c: &mut Client, sql: &str) -> Vec<String> {
    let a = c.query(sql);
    assert!(a.iter().any(|l| l.starts_with("done")), "{sql}: {a:?}");
    let rows = a
        .into_iter()
        .filter_map(|l| l.strip_prefix("row ").map(str::to_string));
    rows.collect()
}

/// Where the catalogs show the extensions, a type, an operator class and an operator family.
fn places(c: &mut Client) -> Vec<String> {
    let sql = "select nspname, count(*) from (select extnamespace from pg_extension \
        where extname in ('vector', 'pg_textsearch') \
        union all select typnamespace from pg_type where typname = 'vector' \
        union all select opcnamespace from pg_opclass where opcname = 'vector_l2_ops' \
        union all select opfnamespace from pg_opfamily where opfname = 'vector_l2_ops') t (n) \
        left join pg_namespace on oid = n group by 1";
    run(c, sql)
}

#[test]
fn extensions_outlive_the_schema_that_they_are_in() {
    let server = server::start(pscale_gateway::Settings::default());
    let c = &mut Client::login(&server.addr, &[("database", "o")]).unwrap();
    let ty = "select 'vector'::regtype, format_type('vector'::regtype, 7)";
    let rights = "select objoid, initprivs from pg_init_privs";
    assert_eq!(places(c), ["public | 7"]);
    assert_eq!(run(c, rights).len(), 1);

    run(c, "alter schema public rename to former");
    assert_eq!(places(c), ["former | 7"]);
    assert_eq!(
        run(
            c,
            "select to_regtype('vector'), to_regtype('former.vector')"
        ),
        ["null | former.vector"]
    );
    // In a statement they are found by any path, and in any schema that is there.
    run(c, "create schema x");
    run(
        c,
        "create table x.a (id int primary key, v vector(2), w x.vector(2))",
    );
    run(c, "create index a_v on x.a using hnsw (v x.vector_l2_ops)");
    run(c, "insert into x.a values (1, '[1,2]', '[3,4]')");
    assert_eq!(
        run(c, "select v operator(x.<->) w, null::x.a is null from x.a"),
        ["2.8284271247461903 | t"]
    );
    for sql in [
        "create table x.b (v nowhere.vector(2))",
        "create index on x.a using hnsw (w nowhere.vector_l2_ops)",
        "select '[1]'::nowhere.vector",
    ] {
        let a = c.query(sql);
        let e = "C 3F000 | M schema \"nowhere\" does not exist";
        assert!(a.iter().any(|l| l.contains(e)), "{sql}: {a:?}");
    }

    run(c, "drop schema former");
    assert_eq!(places(c), ["pg_catalog | 7"]);
    assert_eq!(run(c, ty), ["vector | vector(7)"]);
    assert_eq!(run(c, rights), [""; 0]);
    // As a dump has them, which empties the path.
    run(c, "select set_config('search_path', '', false)");
    run(c, "create table x.c (v vector(2))");
    run(c, "create index on x.c using hnsw (v vector_l2_ops)");
    run(c, "reset search_path");

    // One that is made anew has them again, and the rights that nobody granted are not its first.
    run(c, "create schema public");
    assert_eq!(places(c), ["public | 7"]);
    assert_eq!(run(c, ty), ["vector | vector(7)"]);
    assert_eq!(run(c, rights), [""; 0]);
}

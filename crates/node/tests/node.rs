//! Starting a node: what it makes in its directory, what it finds there again, and what it
//! refuses.

#[path = "../../gateway/tests/support/client.rs"]
mod client;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use client::Client;
use pscale_node::{Config, Error, Node, runtime};
use tokio::runtime::Runtime;

fn directory(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pscale-node-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn config(data: &Path) -> Config {
    Config {
        data: data.into(),
        listen: "127.0.0.1:0".into(),
        password: "secret".into(),
        direct: false,
        ..Config::default()
    }
}

/// A node on a runtime of its own; both end when dropped.
fn start(config: Config) -> Result<(Node, Runtime), Error> {
    let rt = runtime(Some(2)).unwrap();
    let node = rt.block_on(Node::start(config))?;
    Ok((node, rt))
}

fn login(node: &Node) -> Result<Client, String> {
    Client::login(&node.address().to_string(), &[("database", "postgres")])
}

fn stop((node, rt): (Node, Runtime)) {
    drop(node);
    rt.shutdown_timeout(std::time::Duration::from_secs(5));
}

#[test]
fn a_node_finds_its_data_and_its_key_again() {
    let data = directory("again");
    let running = start(config(&data)).unwrap();
    let mut c = login(&running.0).unwrap();
    c.query("create table t (a int primary key)");
    assert_eq!(
        c.query("insert into t values (1)"),
        ["done INSERT 0 1", "ready I"]
    );
    drop(c);
    stop(running);
    let key = data.join("master.key");
    assert_eq!(
        fs::metadata(&key).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(fs::read(&key).unwrap().len(), 32);

    let running = start(config(&data)).unwrap();
    let rows = login(&running.0).unwrap().query("select a from t");
    assert!(rows.contains(&"row 1".to_string()), "{rows:?}");
    // Its clock is the machine's.
    let time = login(&running.0)
        .unwrap()
        .query("select date 'now' > '2025-01-01' as at");
    assert!(time.contains(&"row t".to_string()), "{time:?}");
    // And it ends what runs too long.
    let mut c = login(&running.0).unwrap();
    let rows: Vec<String> = (2..1_000).map(|i| format!("({i})")).collect();
    c.query(&format!("insert into t values {}", rows.join(",")));
    c.query("set statement_timeout = '50ms'");
    let end = c.query("select count(*) from t w, t x, t y, t z where w.a + x.a + y.a + z.a < 0");
    assert!(end.iter().any(|l| l.contains("C 57014")), "{end:?}");
    drop(c);
    stop(running);
    fs::remove_dir_all(&data).unwrap();
}

#[test]
fn a_key_that_does_not_fit_the_data_is_refused() {
    let data = directory("key");
    stop(start(config(&data)).unwrap());
    let key = data.join("master.key");
    let refused = || start(config(&data)).err().unwrap().to_string();

    fs::set_permissions(&key, fs::Permissions::from_mode(0o640)).unwrap();
    assert!(refused().ends_with("master.key may be read by others: its mode must be 0600"));
    fs::remove_file(&key).unwrap();
    // A new one would not open the data.
    let e = refused();
    assert!(e.contains("master.key: No such file"), "{e}");
    assert!(!key.exists());
    let write = |bytes: &[u8]| {
        fs::write(&key, bytes).unwrap();
        fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
    };
    write(b"short");
    assert!(refused().ends_with("master.key is no key"));
    write(&[7; 32]);
    let e = refused();
    assert!(e.starts_with("the log did not open"), "{e}");
    fs::remove_dir_all(&data).unwrap();
}

#[test]
fn an_address_in_use_is_refused() {
    let (a, b) = (directory("first"), directory("second"));
    let running = start(config(&a)).unwrap();
    let mut second = config(&b);
    second.listen = running.0.address().to_string();
    let e = start(second).err().unwrap();
    assert!(matches!(e, Error::Io(_)), "{e}");
    stop(running);
    fs::remove_dir_all(&a).unwrap();
    assert!(!b.exists(), "nothing is made first");
}

#[test]
fn the_binary_says_what_is_wrong() {
    let run = |args: &[&str]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_pscale"));
        let out = c.args(args).env("PSCALE_PASSWORD", "x").output().unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (out.status.code(), text(out.stdout), text(out.stderr))
    };
    let (code, out, _) = run(&["--help"]);
    assert!(code == Some(0) && out.starts_with("pscale: "), "{out}");
    let (code, _, err) = run(&["--what"]);
    assert_eq!(
        (code, &*err),
        (Some(2), "pscale: unknown argument \"--what\"; see --help\n")
    );
    let (code, _, err) = run(&["--data=/proc/nowhere"]);
    assert!(code == Some(1) && err.starts_with("pscale: "), "{err}");
}

/// The threads of this process by the name `pscale-help`.
fn helpers() -> usize {
    let threads = fs::read_dir("/proc/self/task").unwrap();
    let names = threads.filter_map(|t| fs::read_to_string(t.ok()?.path().join("comm")).ok());
    names.filter(|n| n.trim() == "pscale-help").count()
}

#[test]
fn a_node_has_a_helper_for_each_further_core_until_it_ends() {
    let data = directory("helpers");
    let before = helpers();
    let mut c = config(&data);
    c.threads = Some(9);
    let running = start(c).unwrap();
    let mut client = login(&running.0).unwrap();
    client.query("create table t (a int primary key)");
    let rows: Vec<String> = (0..60_000).map(|i| format!("({i})")).collect();
    client.query(&format!("insert into t values {}", rows.join(",")));
    assert!(helpers() >= before + 8);
    // A transaction's end while all may be at work.
    for _ in 0..20 {
        let got = client.query("select count(*), sum(a) from t where a % 3 = 0");
        assert_eq!(got[1], "row 20000 | 599970000");
    }
    drop(client);
    stop(running);
}

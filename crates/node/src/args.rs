//! The binary's command line.

use std::path::PathBuf;
use std::time::Duration;

use crate::node::MOST_OWN;
use crate::{Certificates, Close, ClusterFile, Config, Membership, Objects};

/// What `--help` prints.
pub const USAGE: &str = "\
pscale: a Postgres-compatible database server

Usage: pscale --data DIR [options]

  --data DIR              where the node keeps its log and its key (made if missing)
  --listen ADDR           address and port (default 127.0.0.1:5432)
  --user NAME             the role clients log in as (default postgres)
  --password-file FILE    its password; without it, the variable PSCALE_PASSWORD
  --database NAME         a database made if missing (default: the user's name)
  --max-connections N     clients served at once (default 100)
  --threads N             threads that all sessions share (default: one per core)
  --close-idle SECONDS    a database that no client has used for so long leaves memory, and is
                          read again by the next (default 60; 0: never)
  --own-threads N         while no more than N sessions are busy, each has a thread of its own
                          beside those: 512 at most (default: two per core; 0: never). For
                          clients on this machine eight times as many
  --query-memory MB       what one query may keep in memory (default 256)
  --all-query-memory MB   what all queries may keep in memory together (default 1024); one
                          database gets four fifths of it at most
  --data-memory MB        what all rows in memory may take (default 1024)
  --store URL             keep rows in an object store, s3://BUCKET or gs://BUCKET, and only the
                          newest in memory. For S3 the variables AWS_REGION, AWS_ENDPOINT_URL,
                          AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY are read (without keys:
                          the instance's role), for GCS GOOGLE_APPLICATION_CREDENTIALS and
                          STORAGE_EMULATOR_HOST
  --cache-memory MB       memory for blocks read from the store (default 1024); search indexes
                          in use take up to half as much more
  --cache-disk MB         disk for them, in the data directory: 128 or more (default none)
  --unlocked-cache        go on where the process may not lock the cache in memory, so that
                          the system may swap it out
  --unchecked-files       do not read each new file again before it goes to the store and older
                          ones go. The check finds what a faulty processor or memory wrote wrong
  --clock-error US        this machine's clock is never further from true time than so many
                          microseconds: vouched for by you, needed to write to databases
                          spread over groups
  --cluster FILE          serve with other nodes: the file names them, a line each,
                          \"node ID HOST:PORT ZONE\" or \"group ID NODE...\", and is the same on all;
                          \"max_offset US\" says how far clocks may be apart (default 10000);
                          it needs all of --node, --cluster-key and the three --peer files
  --node N                which of the file's nodes this is
  --cluster-key FILE      32 random bytes, the same on all nodes: what is stored is sealed under them
  --peer-cert FILE        this node's certificate, for the name node-N.pscale.internal
  --peer-key FILE         its key
  --peer-ca FILE          the certificate of the authority that signed those of all nodes
  --peer-listen ADDR      where to listen for the other nodes (default: the file's HOST:PORT)
  --buffered              write the log through the page cache, for file systems without
                          direct I/O
  --help                  print this
";

/// A command line read.
#[derive(Clone, Debug)]
pub enum Args {
    /// `--help`.
    Help,
    /// Run a node.
    Run(Box<Config>),
}

fn number(name: &str, v: &str) -> Result<usize, String> {
    match v.parse() {
        Ok(n) if n > 0 => Ok(n),
        _ => Err(format!("{name} needs a number above 0, not \"{v}\"")),
    }
}

/// The options about other nodes.
#[derive(Default)]
struct Cluster {
    file: Option<String>,
    node: Option<u64>,
    key: Option<String>,
    certificate: Option<String>,
    certificate_key: Option<String>,
    authority: Option<String>,
    listen: Option<String>,
}

impl Cluster {
    fn is_given(&self) -> bool {
        let files = [&self.key, &self.certificate, &self.certificate_key];
        let rest = [&self.authority, &self.listen];
        self.node.is_some() || files.into_iter().chain(rest).any(Option::is_some)
    }

    /// What they say together, none for a node alone.
    fn read(
        self,
        read: impl Fn(&str) -> std::io::Result<String>,
    ) -> Result<Option<Membership>, String> {
        let given = self.is_given();
        let Some(path) = self.file else {
            return match given {
                true => Err("what is said of other nodes needs --cluster".into()),
                false => Ok(None),
            };
        };
        let needs = |name: &str| format!("--cluster needs {name}");
        let text = |file: Option<String>, name: &str| {
            let file = file.ok_or_else(|| needs(name))?;
            read(&file).map_err(|e| format!("{file}: {e}"))
        };
        let file = read(&path).map_err(|e| e.to_string());
        let file = file.and_then(|t| ClusterFile::parse(&t));
        Ok(Some(Membership {
            file: file.map_err(|e| format!("{path}: {e}"))?,
            node: self.node.ok_or_else(|| needs("--node"))?,
            key: self.key.ok_or_else(|| needs("--cluster-key"))?.into(),
            certificates: Certificates {
                own: text(self.certificate, "--peer-cert")?,
                key: text(self.certificate_key, "--peer-key")?,
                authority: text(self.authority, "--peer-ca")?,
            },
            listen: self.listen,
        }))
    }
}

impl Args {
    /// Reads the arguments after the program's name. `env` looks a variable up and `read` a file.
    pub fn parse(
        args: impl IntoIterator<Item = String>,
        env: impl Fn(&str) -> Option<String>,
        read: impl Fn(&str) -> std::io::Result<String>,
    ) -> Result<Args, String> {
        let mut c = Config::default();
        let (mut data, mut password, mut database) = (None, None, None);
        let mut cluster = Cluster::default();
        let mut args = args.into_iter();
        while let Some(a) = args.next() {
            match &*a {
                "--help" | "-h" => return Ok(Args::Help),
                "--buffered" => {
                    c.direct = false;
                    continue;
                }
                "--unlocked-cache" => {
                    c.cache.unlocked = true;
                    continue;
                }
                "--unchecked-files" => {
                    c.check_files = false;
                    continue;
                }
                _ => {}
            }
            let (name, given) = match a.split_once('=') {
                Some((n, v)) => (n.to_string(), Some(v.to_string())),
                None => (a, None),
            };
            let mut value = || {
                let v = given.clone().or_else(|| args.next());
                v.ok_or_else(|| format!("{name} needs a value"))
            };
            match &*name {
                "--data" => data = Some(PathBuf::from(value()?)),
                "--listen" => c.listen = value()?,
                "--user" => c.user = value()?,
                "--password-file" => {
                    let file = value()?;
                    let text = read(&file).map_err(|e| format!("{file}: {e}"))?;
                    password = Some(text.trim_end_matches(['\r', '\n']).to_string());
                }
                "--database" => database = Some(value()?),
                "--max-connections" => c.sql.max_connections = number(&name, &value()?)?,
                "--threads" => c.threads = Some(number(&name, &value()?)?),
                "--own-threads" => {
                    let v = value()?;
                    let n = v.parse().ok().filter(|n| *n <= MOST_OWN).ok_or_else(|| {
                        format!("{name} needs a number up to {MOST_OWN}, not \"{v}\"")
                    })?;
                    c.own_threads = Some(n);
                }
                "--close-idle" => {
                    let v = value()?;
                    let seconds = v
                        .parse::<u32>()
                        .map_err(|_| format!("{name} needs a number of seconds, not \"{v}\""))?;
                    c.sql.close_idle = Duration::from_secs(seconds.into());
                }
                "--query-memory" => c.sql.query_memory = megabytes(&name, &value()?)?,
                "--all-query-memory" => c.sql.all_query_memory = megabytes(&name, &value()?)?,
                "--data-memory" => c.data_memory = megabytes(&name, &value()?)?,
                "--clock-error" => {
                    let micros = number(&name, &value()?)? as u64;
                    c.clock_error = Some(Duration::from_micros(micros));
                }
                "--store" => c.objects = Some(Objects::connect(&value()?, &env, &read)?),
                "--cache-memory" => c.cache.memory = megabytes(&name, &value()?)?,
                "--cache-disk" => {
                    c.cache.disk = megabytes(&name, &value()?)? as u64;
                    if c.cache.disk < Close::DISK_MIN {
                        let least = Close::DISK_MIN >> 20;
                        return Err(format!("{name} needs {least} or more"));
                    }
                }
                "--cluster" => cluster.file = Some(value()?),
                "--node" => cluster.node = Some(number(&name, &value()?)? as u64),
                "--cluster-key" => cluster.key = Some(value()?),
                "--peer-cert" => cluster.certificate = Some(value()?),
                "--peer-key" => cluster.certificate_key = Some(value()?),
                "--peer-ca" => cluster.authority = Some(value()?),
                "--peer-listen" => cluster.listen = Some(value()?),
                _ => return Err(format!("unknown argument \"{name}\"; see --help")),
            }
        }
        c.cluster = cluster.read(&read)?;
        c.data = data.ok_or("--data is needed: where the node keeps its files")?;
        let password = password.or_else(|| env("PSCALE_PASSWORD"));
        c.password = password
            .filter(|p| !p.is_empty())
            .ok_or("a password is needed: --password-file or PSCALE_PASSWORD")?;
        c.database = database.unwrap_or_else(|| c.user.clone());
        Ok(Args::Run(Box::new(c)))
    }
}

fn megabytes(name: &str, v: &str) -> Result<usize, String> {
    let n = number(name, v)?;
    n.checked_mul(1 << 20)
        .ok_or_else(|| format!("{name} is too large"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str], password: Option<&str>) -> Result<Args, String> {
        let password = password.map(str::to_string);
        Args::parse(
            args.iter().map(|a| a.to_string()),
            |name| password.clone().filter(|_| name == "PSCALE_PASSWORD"),
            |file| match file {
                "/pw" => Ok("secret\n".into()),
                "/cluster" => Ok("node 1 a:1 z\nnode 2 b:1 z\ngroup 1 1 2".into()),
                "/what" => Ok("node 1".into()),
                "/cert" | "/key" | "/ca" => Ok(file.into()),
                _ => Err(std::io::Error::other("no such file")),
            },
        )
    }

    fn config(args: &[&str]) -> Config {
        match parse(args, Some("p")).unwrap() {
            Args::Run(c) => *c,
            Args::Help => panic!("help"),
        }
    }

    #[test]
    fn reads_every_argument() {
        let c = config(&["--data", "/d"]);
        assert_eq!(
            (&*c.user, &*c.database, &*c.password),
            ("postgres", "postgres", "p")
        );
        assert!(c.check_files && c.direct && c.threads.is_none() && c.own_threads.is_none());
        assert_eq!(c.sql.close_idle, Duration::from_secs(60));
        let c = config(&[
            "--data=/d",
            "--listen=0.0.0.0:1",
            "--user",
            "u",
            "--password-file",
            "/pw",
            "--max-connections",
            "7",
            "--threads=2",
            "--own-threads=0",
            "--query-memory=3",
            "--all-query-memory=6",
            "--data-memory=4",
            "--buffered",
            "--cache-memory=5",
            "--cache-disk=128",
            "--unlocked-cache",
            "--unchecked-files",
            "--store=s3://rows",
            "--clock-error=200",
            "--close-idle=0",
        ]);
        assert_eq!(
            (&*c.listen, &*c.user, &*c.database),
            ("0.0.0.0:1", "u", "u")
        );
        assert_eq!(
            (&*c.password, c.threads, c.direct),
            ("secret", Some(2), false)
        );
        assert_eq!((c.sql.max_connections, c.own_threads), (7, Some(0)));
        assert_eq!((c.sql.query_memory, c.data_memory), (3 << 20, 4 << 20));
        assert_eq!(c.sql.all_query_memory, 6 << 20);
        assert_eq!(c.sql.close_idle, Duration::ZERO);
        assert!(!c.check_files);
        assert_eq!(c.clock_error, Some(Duration::from_micros(200)));
        let close = &c.cache;
        assert_eq!(
            (close.memory, close.disk, close.unlocked),
            (5 << 20, 128 << 20, true)
        );
        assert_eq!(c.objects.unwrap().url, "s3://rows");
        assert_eq!(config(&["--data=/d", "--database=x"]).database, "x");
        assert!(matches!(parse(&["-h"], None), Ok(Args::Help)));
    }

    const MEMBER: [&str; 6] = [
        "--cluster=/cluster",
        "--node=2",
        "--cluster-key=/k",
        "--peer-cert=/cert",
        "--peer-key=/key",
        "--peer-ca=/ca",
    ];

    #[test]
    fn a_member_of_a_cluster_needs_all_that_makes_one() {
        assert!(config(&["--data=/d"]).cluster.is_none());
        let with = |args: &[&'static str]| [&["--data=/d"], args].concat();
        let c = config(&with(&MEMBER)).cluster.unwrap();
        assert_eq!((c.node, c.key.to_str(), c.listen), (2, Some("/k"), None));
        assert_eq!(c.file.groups[&1], [1, 2]);
        let pem = c.certificates;
        assert_eq!(
            (&*pem.own, &*pem.key, &*pem.authority),
            ("/cert", "/key", "/ca")
        );
        let c = config(&with(&[&MEMBER[..], &["--peer-listen=[::]:9"]].concat()));
        assert_eq!(c.cluster.unwrap().listen.as_deref(), Some("[::]:9"));
        for (missing, option) in MEMBER.iter().enumerate().skip(1) {
            let mut args = MEMBER.to_vec();
            let name = args.remove(missing).split('=').next().unwrap();
            let e = parse(&with(&args), Some("p")).unwrap_err();
            assert_eq!(e, format!("--cluster needs {name}"));
            // And none of them says anything alone.
            let e = parse(&with(&[option]), Some("p")).unwrap_err();
            assert_eq!(e, "what is said of other nodes needs --cluster");
        }
        let e = parse(&with(&["--peer-listen=a:1"]), Some("p")).unwrap_err();
        assert_eq!(e, "what is said of other nodes needs --cluster");
        for (file, want) in [
            ("--cluster=/what", "/what: line 1: neither"),
            ("--cluster=/none", "/none: no such file"),
        ] {
            let e = parse(&with(&[file, "--node=1"]), Some("p")).unwrap_err();
            assert!(e.starts_with(want), "{e}");
        }
    }

    #[test]
    fn refuses_what_it_cannot_use() {
        for (args, password, want) in [
            (&["--user=u"][..], Some("p"), "--data is needed"),
            (&["--data=/d"], None, "a password is needed"),
            (&["--data=/d"], Some(""), "a password is needed"),
            (&["--data"], Some("p"), "--data needs a value"),
            (&["--threads=0"], Some("p"), "--threads needs a number"),
            (
                &["--own-threads=x"],
                Some("p"),
                "--own-threads needs a number",
            ),
            (&["--own-threads=513"], Some("p"), "a number up to 512"),
            (
                &["--query-memory=99999999999999999"],
                Some("p"),
                "too large",
            ),
            (
                &["--store=file:///x"],
                Some("p"),
                "--store needs s3://BUCKET",
            ),
            (&["--cache-disk=127"], Some("p"), "--cache-disk needs 128"),
            (&["--what"], Some("p"), "unknown argument \"--what\""),
            (&["--password-file=/none"], None, "/none: no such file"),
        ] {
            let e = parse(args, password).unwrap_err();
            assert!(e.contains(want), "{args:?}: {e}");
        }
    }
}

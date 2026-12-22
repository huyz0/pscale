//! The binary's command line.

use std::path::PathBuf;

use crate::{Close, Config, Objects};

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
  --threads N             threads that run statements (default: one per core)
  --query-memory MB       what one query may keep in memory (default 256)
  --data-memory MB        what all rows in memory may take (default 1024)
  --store URL             keep rows in an object store, s3://BUCKET or gs://BUCKET, and only the
                          newest in memory. For S3 the variables AWS_REGION, AWS_ENDPOINT_URL,
                          AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY are read (without keys:
                          the instance's role), for GCS GOOGLE_APPLICATION_CREDENTIALS and
                          STORAGE_EMULATOR_HOST
  --cache-memory MB       memory for blocks read from the store (default 1024)
  --cache-disk MB         disk for them, in the data directory: 128 or more (default none)
  --unlocked-cache        go on where the process may not lock the cache in memory, so that
                          the system may swap it out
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

impl Args {
    /// Reads the arguments after the program's name. `env` looks a variable up and `read` a file.
    pub fn parse(
        args: impl IntoIterator<Item = String>,
        env: impl Fn(&str) -> Option<String>,
        read: impl Fn(&str) -> std::io::Result<String>,
    ) -> Result<Args, String> {
        let mut c = Config::default();
        let (mut data, mut password, mut database) = (None, None, None);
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
                "--query-memory" => c.sql.query_memory = megabytes(&name, &value()?)?,
                "--data-memory" => c.data_memory = megabytes(&name, &value()?)?,
                "--store" => c.objects = Some(Objects::connect(&value()?, &env, &read)?),
                "--cache-memory" => c.cache.memory = megabytes(&name, &value()?)?,
                "--cache-disk" => {
                    c.cache.disk = megabytes(&name, &value()?)? as u64;
                    if c.cache.disk < Close::DISK_MIN {
                        let least = Close::DISK_MIN >> 20;
                        return Err(format!("{name} needs {least} or more"));
                    }
                }
                _ => return Err(format!("unknown argument \"{name}\"; see --help")),
            }
        }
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
        assert!(c.direct && c.threads.is_none());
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
            "--query-memory=3",
            "--data-memory=4",
            "--buffered",
            "--cache-memory=5",
            "--cache-disk=128",
            "--unlocked-cache",
            "--store=s3://rows",
        ]);
        assert_eq!(
            (&*c.listen, &*c.user, &*c.database),
            ("0.0.0.0:1", "u", "u")
        );
        assert_eq!(
            (&*c.password, c.threads, c.direct),
            ("secret", Some(2), false)
        );
        assert_eq!(c.sql.max_connections, 7);
        assert_eq!((c.sql.query_memory, c.data_memory), (3 << 20, 4 << 20));
        let close = &c.cache;
        assert_eq!(
            (close.memory, close.disk, close.unlocked),
            (5 << 20, 128 << 20, true)
        );
        assert_eq!(c.objects.unwrap().url, "s3://rows");
        assert_eq!(config(&["--data=/d", "--database=x"]).database, "x");
        assert!(matches!(parse(&["-h"], None), Ok(Args::Help)));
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

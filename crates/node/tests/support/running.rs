//! The `pscale` binary, running until dropped.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// The binary on a free port; its password is `secret`.
pub struct Running {
    child: Child,
    pub address: String,
}

impl Running {
    pub fn start(data: &Path) -> Running {
        Self::with(data, &[])
    }

    /// With these options too.
    pub fn with(data: &Path, options: &[&str]) -> Running {
        Self::saying(data, options, Stdio::inherit())
    }

    /// The same; what it says on standard error goes to `said`.
    pub fn saying(data: &Path, options: &[&str], said: impl Into<Stdio>) -> Running {
        let mut child = Command::new(env!("CARGO_BIN_EXE_pscale"))
            .args(options)
            .args([
                "--listen=127.0.0.1:0",
                "--buffered",
                "--threads=2",
                "--data",
            ])
            .arg(data)
            .env("PSCALE_PASSWORD", "secret")
            .stdout(Stdio::piped())
            .stderr(said)
            .spawn()
            .unwrap();
        let mut line = String::new();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        out.read_line(&mut line).unwrap();
        let address = line.trim().strip_prefix("listening on ").expect(&line);
        Running {
            address: address.into(),
            child,
        }
    }
}

impl Drop for Running {
    /// `SIGKILL`: nothing of the process runs any more.
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Running {
    /// The process.
    #[allow(dead_code, reason = "some ask")]
    pub fn pid(&self) -> u32 {
        self.child.id()
    }
}

/// An empty directory of this test process.
pub fn directory(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pscale-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

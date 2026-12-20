//! Substrate latency profiles: the published substrate figures as distributions.
//!
//! A profile is the TOML file format of `profiles/` at the repository root
//! (see its README): per-region one-way network latency within an AZ and per
//! AZ pair, a durable NVMe append, and S3 request latencies. Each
//! distribution is a list of `[quantile, microseconds]` points from quantile
//! 0 to 1, sampled by linear interpolation of the inverse CDF.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use serde::Deserialize;

use crate::entropy::Entropy;

/// Why a profile was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileError(String);

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ProfileError {}

fn err(msg: impl Into<String>) -> ProfileError {
    ProfileError(msg.into())
}

/// A latency distribution given by points of its inverse CDF.
#[derive(Debug, Clone, PartialEq)]
pub struct Distribution {
    quantiles: Vec<f64>,
    micros: Vec<f64>,
}

impl Distribution {
    /// Checks the points: at least two, quantiles from exactly 0 to exactly 1,
    /// both coordinates non-decreasing, values finite and non-negative.
    pub fn new(points: &[[f64; 2]]) -> Result<Self, ProfileError> {
        if points.len() < 2 {
            return Err(err("a distribution needs at least two points"));
        }
        let quantiles: Vec<f64> = points.iter().map(|p| p[0]).collect();
        let micros: Vec<f64> = points.iter().map(|p| p[1]).collect();
        if quantiles[0] != 0.0 || quantiles[quantiles.len() - 1] != 1.0 {
            return Err(err("quantiles must start at 0 and end at 1"));
        }
        if micros.iter().any(|v| !v.is_finite() || *v < 0.0) {
            return Err(err("values must be finite and non-negative"));
        }
        let ascending = |v: &[f64]| v.windows(2).all(|w| w[0] <= w[1]);
        if !ascending(&quantiles) || !ascending(&micros) {
            return Err(err("quantiles and values must both be non-decreasing"));
        }
        Ok(Self { quantiles, micros })
    }

    /// The value at quantile `q` in `[0, 1]`, in microseconds.
    pub fn quantile_micros(&self, q: f64) -> f64 {
        let q = q.clamp(0.0, 1.0);
        // The first point whose quantile is above q bounds the segment.
        let hi = self
            .quantiles
            .partition_point(|&x| x <= q)
            .clamp(1, self.quantiles.len() - 1);
        let (q0, q1) = (self.quantiles[hi - 1], self.quantiles[hi]);
        let (v0, v1) = (self.micros[hi - 1], self.micros[hi]);
        if q1 == q0 {
            return v1;
        }
        v0 + (v1 - v0) * (q - q0) / (q1 - q0)
    }

    /// One draw.
    pub fn sample(&self, rng: &mut Entropy) -> Duration {
        let micros = self.quantile_micros(rng.unit());
        Duration::from_nanos((micros * 1000.0).round() as u64)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDistribution {
    points: Vec<[f64; 2]>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawNet {
    intra_az: RawDistribution,
    pair: BTreeMap<String, RawDistribution>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDisk {
    fsync: RawDistribution,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRequests {
    put: RawDistribution,
    get: RawDistribution,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawS3 {
    standard: RawRequests,
    express: RawRequests,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProfile {
    schema: u32,
    name: String,
    status: String,
    azs: Vec<String>,
    net: RawNet,
    disk: RawDisk,
    s3: RawS3,
}

/// The storage class of an object-store request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum S3Class {
    /// S3 Standard, multi-AZ.
    Standard,
    /// S3 Express One Zone.
    Express,
}

/// A request kind for [`Profile::s3`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum S3Op {
    /// PUT, to last byte acknowledged.
    Put,
    /// GET, to last byte received.
    Get,
}

/// A parsed, checked substrate profile.
#[derive(Debug, Clone)]
pub struct Profile {
    name: String,
    status: String,
    azs: Vec<String>,
    intra_az: Distribution,
    /// Indexed by the AZ indices `(a, b)` with `a < b`.
    pairs: BTreeMap<(usize, usize), Distribution>,
    fsync: Distribution,
    s3: [[Distribution; 2]; 2],
}

impl Profile {
    /// Parses and checks a profile: schema 1, at least two AZs, a pair for
    /// every two of them and none for anything else.
    pub fn parse(text: &str) -> Result<Self, ProfileError> {
        let raw: RawProfile = toml::from_str(text).map_err(|e| err(e.to_string()))?;
        if raw.schema != 1 {
            return Err(err(format!("schema {} is not 1", raw.schema)));
        }
        if raw.azs.len() < 2 {
            return Err(err("a profile needs at least two AZs"));
        }
        let index = |az: &str| raw.azs.iter().position(|a| a == az);
        let mut pairs = BTreeMap::new();
        for (key, dist) in &raw.net.pair {
            let (a, b) = key
                .split_once('/')
                .ok_or_else(|| err(format!("pair '{key}' is not 'az/az'")))?;
            let (ia, ib) = match (index(a), index(b)) {
                (Some(ia), Some(ib)) if ia != ib => (ia.min(ib), ia.max(ib)),
                _ => return Err(err(format!("pair '{key}' does not name two listed AZs"))),
            };
            let d =
                Distribution::new(&dist.points).map_err(|e| err(format!("pair '{key}': {e}")))?;
            if pairs.insert((ia, ib), d).is_some() {
                return Err(err(format!("pair '{key}' is given twice")));
            }
        }
        let n = raw.azs.len();
        if pairs.len() != n * (n - 1) / 2 {
            return Err(err("every two AZs need exactly one pair"));
        }
        let dist = |what: &str, d: &RawDistribution| {
            Distribution::new(&d.points).map_err(|e| err(format!("{what}: {e}")))
        };
        Ok(Self {
            intra_az: dist("net.intra_az", &raw.net.intra_az)?,
            fsync: dist("disk.fsync", &raw.disk.fsync)?,
            s3: [
                [
                    dist("s3.standard.put", &raw.s3.standard.put)?,
                    dist("s3.standard.get", &raw.s3.standard.get)?,
                ],
                [
                    dist("s3.express.put", &raw.s3.express.put)?,
                    dist("s3.express.get", &raw.s3.express.get)?,
                ],
            ],
            name: raw.name,
            status: raw.status,
            azs: raw.azs,
            pairs,
        })
    }

    /// The profile's name, such as `aws-ap-northeast-1`.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// `provisional` until the figures are measured by pscale.
    pub fn status(&self) -> &str {
        &self.status
    }

    /// The AZ names; an AZ is referred to by its index in this list.
    pub fn azs(&self) -> &[String] {
        &self.azs
    }

    /// One-way network latency between AZs `a` and `b` (the same AZ when equal).
    pub fn net(&self, a: usize, b: usize) -> &Distribution {
        assert!(
            a < self.azs.len() && b < self.azs.len(),
            "AZ index out of range"
        );
        if a == b {
            &self.intra_az
        } else {
            &self.pairs[&(a.min(b), a.max(b))]
        }
    }

    /// A durable append on NVMe.
    pub fn fsync(&self) -> &Distribution {
        &self.fsync
    }

    /// An object-store request.
    pub fn s3(&self, class: S3Class, op: S3Op) -> &Distribution {
        &self.s3[class as usize][op as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(points: &[[f64; 2]]) -> Result<Distribution, ProfileError> {
        Distribution::new(points)
    }

    #[test]
    fn interpolates_between_points() {
        let x = d(&[[0.0, 10.0], [0.5, 20.0], [1.0, 40.0]]).unwrap();
        assert_eq!(x.quantile_micros(0.0), 10.0);
        assert_eq!(x.quantile_micros(0.25), 15.0);
        assert_eq!(x.quantile_micros(0.5), 20.0);
        assert_eq!(x.quantile_micros(0.75), 30.0);
        assert_eq!(x.quantile_micros(1.0), 40.0);
        assert_eq!(x.quantile_micros(2.0), 40.0);
        assert_eq!(x.quantile_micros(-1.0), 10.0);
    }

    #[test]
    fn a_repeated_quantile_is_a_step() {
        let x = d(&[[0.0, 1.0], [0.5, 2.0], [0.5, 9.0], [1.0, 10.0]]).unwrap();
        assert_eq!(x.quantile_micros(0.5), 9.0);
        assert!(x.quantile_micros(0.49) < 2.0);
    }

    #[test]
    fn refuses_bad_points() {
        assert!(d(&[[0.0, 1.0]]).is_err());
        assert!(d(&[[0.1, 1.0], [1.0, 2.0]]).is_err());
        assert!(d(&[[0.0, 1.0], [0.9, 2.0]]).is_err());
        assert!(d(&[[0.0, 2.0], [1.0, 1.0]]).is_err());
        assert!(d(&[[0.0, 1.0], [0.6, 2.0], [0.5, 3.0], [1.0, 4.0]]).is_err());
        assert!(d(&[[0.0, -1.0], [1.0, 2.0]]).is_err());
        assert!(d(&[[0.0, 1.0], [1.0, f64::INFINITY]]).is_err());
    }

    #[test]
    fn samples_stay_within_bounds_and_match_quantiles() {
        let x = d(&[[0.0, 100.0], [0.5, 200.0], [0.99, 400.0], [1.0, 1000.0]]).unwrap();
        let mut rng = Entropy::new(11);
        let mut v: Vec<Duration> = (0..20_000).map(|_| x.sample(&mut rng)).collect();
        v.sort();
        assert!(v[0] >= Duration::from_micros(100));
        assert!(v[v.len() - 1] <= Duration::from_micros(1000));
        let median = v[v.len() / 2].as_secs_f64() * 1e6;
        assert!((190.0..210.0).contains(&median), "{median}");
        // Compare the empirical CDF at the 400 us point, not the sampled
        // p99: past it the curve rises 600 us in 1% of mass, so the sampled
        // p99 swings by tens of microseconds between seeds.
        let below = v
            .iter()
            .filter(|d| **d <= Duration::from_micros(400))
            .count();
        let cdf = below as f64 / v.len() as f64;
        assert!((0.987..0.993).contains(&cdf), "{cdf}");
    }

    const SMALL: &str = r#"
schema = 1
name = "t"
status = "provisional"
azs = ["a", "b"]
[net.intra_az]
points = [[0.0, 1.0], [1.0, 2.0]]
[net.pair."b/a"]
points = [[0.0, 10.0], [1.0, 20.0]]
[disk.fsync]
points = [[0.0, 3.0], [1.0, 4.0]]
[s3.standard.put]
points = [[0.0, 5.0], [1.0, 6.0]]
[s3.standard.get]
points = [[0.0, 7.0], [1.0, 8.0]]
[s3.express.put]
points = [[0.0, 9.0], [1.0, 10.0]]
[s3.express.get]
points = [[0.0, 11.0], [1.0, 12.0]]
"#;

    #[test]
    fn parses_and_looks_up() {
        let p = Profile::parse(SMALL).unwrap();
        assert_eq!((p.name(), p.status()), ("t", "provisional"));
        assert_eq!(p.azs(), ["a", "b"]);
        assert_eq!(p.net(0, 0).quantile_micros(0.0), 1.0);
        assert_eq!(p.net(0, 1).quantile_micros(0.0), 10.0);
        assert_eq!(p.net(1, 0).quantile_micros(1.0), 20.0);
        assert_eq!(p.fsync().quantile_micros(0.0), 3.0);
        assert_eq!(p.s3(S3Class::Standard, S3Op::Put).quantile_micros(0.0), 5.0);
        assert_eq!(p.s3(S3Class::Standard, S3Op::Get).quantile_micros(0.0), 7.0);
        assert_eq!(p.s3(S3Class::Express, S3Op::Put).quantile_micros(0.0), 9.0);
        assert_eq!(p.s3(S3Class::Express, S3Op::Get).quantile_micros(0.0), 11.0);
    }

    #[test]
    #[should_panic(expected = "AZ index out of range")]
    fn net_refuses_unknown_az() {
        Profile::parse(SMALL).unwrap().net(0, 2);
    }

    fn refused(edit: impl Fn(&str) -> String) -> String {
        Profile::parse(&edit(SMALL)).unwrap_err().to_string()
    }

    #[test]
    fn refuses_bad_profiles() {
        assert!(refused(|t| t.replace("schema = 1", "schema = 2")).contains("schema 2"));
        assert!(
            refused(|t| t.replace(r#"azs = ["a", "b"]"#, r#"azs = ["a"]"#)).contains("two AZs")
        );
        assert!(refused(|t| t.replace("\"b/a\"", "\"b-a\"")).contains("is not 'az/az'"));
        assert!(refused(|t| t.replace("\"b/a\"", "\"b/c\"")).contains("two listed AZs"));
        assert!(refused(|t| t.replace("\"b/a\"", "\"a/a\"")).contains("two listed AZs"));
        assert!(
            refused(|t| t.replace(r#"azs = ["a", "b"]"#, r#"azs = ["a", "b", "c"]"#))
                .contains("exactly one pair")
        );
        assert!(
            refused(|t| t.replace("[[0.0, 3.0], [1.0, 4.0]]", "[[0.0, 3.0]]"))
                .contains("disk.fsync")
        );
        assert!(
            refused(|t| t.replace("[[0.0, 10.0], [1.0, 20.0]]", "[[0.0, 30.0], [1.0, 20.0]]"))
                .contains("pair 'b/a'")
        );
        assert!(refused(|t| t.replace("status", "stat")).contains("status"));
        assert!(
            refused(|t| format!("{t}\n[net.pair.\"a/b\"]\npoints = [[0.0, 1.0], [1.0, 2.0]]\n"))
                .contains("twice")
        );
    }

    #[test]
    fn error_displays_its_reason() {
        let e = Distribution::new(&[]).unwrap_err();
        assert_eq!(e.to_string(), "a distribution needs at least two points");
        let _: &dyn std::error::Error = &e;
    }
}

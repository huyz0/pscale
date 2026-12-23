//! The rows and queries of `scripts/search-vs-pg.sh`: written for Postgres, and timed here.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::hint::black_box;
use std::path::Path;

use criterion::Criterion;
use lucene_mvcc::VersionedIndex;
use lucene_search::knn_search::KnnTarget;

use super::{DIMENSIONS, Rng, any, packed, schema, sealed, term};

const ROWS: u64 = 200_000;
const QUERIES: usize = 40;
const WORDS: f64 = 20_000.0;

impl Rng {
    fn fraction(&mut self) -> f64 {
        self.next(1 << 40) as f64 / (1u64 << 40) as f64
    }

    /// The word of rank r comes about 1/r as often as the first, as in a language.
    fn word(&mut self, from: f64, to: f64) -> String {
        let rank = from * (to / from).powf(self.fraction());
        format!("w{}", rank as u64)
    }

    /// Near one of the centres, as embeddings of like things are near each other.
    pub fn near(&mut self, centres: &[Vec<f32>]) -> Vec<f32> {
        let centre = &centres[self.next(centres.len() as u64) as usize];
        let noise = self.vector(centre.len());
        centre.iter().zip(noise).map(|(c, n)| c + n * 0.6).collect()
    }
}

fn distance(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(a, b)| (a - b) * (a - b)).sum()
}

/// Writes `rows.tsv` and `queries.tsv` to `dir`, and prints what each kind of query takes here.
pub fn run(dir: &Path) {
    let mut rng = Rng(9);
    let centres: Vec<Vec<f32>> = (0..1_000).map(|_| rng.vector(DIMENSIONS)).collect();
    let row = |rng: &mut Rng| -> (Vec<String>, Vec<f32>) {
        let words = (0..50).map(|_| rng.word(1.0, WORDS)).collect();
        (words, rng.near(&centres))
    };
    let rows: Vec<_> = (0..ROWS).map(|_| row(&mut rng)).collect();
    let mut text = String::new();
    for (id, (words, vector)) in rows.iter().enumerate() {
        writeln!(text, "{id}\t{}\t{vector:?}", words.join(" ")).unwrap();
    }
    std::fs::write(dir.join("rows.tsv"), text).unwrap();

    let near: Vec<Vec<f32>> = (0..QUERIES).map(|_| rng.near(&centres)).collect();
    // Not the few words that nearly every row has.
    let mut words = |n: usize| -> Vec<Vec<String>> {
        let one = |_| (0..n).map(|_| rng.word(10.0, 5_000.0)).collect();
        (0..QUERIES).map(one).collect()
    };
    let texts = [("one_term", words(1)), ("two_terms", words(2))];
    let mut asked = String::new();
    for (name, queries) in &texts {
        for q in queries {
            writeln!(asked, "{name}\t{}", q.join(" | ")).unwrap();
        }
    }
    let exact: Vec<BTreeSet<u64>> = near.iter().map(|q| nearest(&rows, q)).collect();
    for (q, exact) in near.iter().zip(&exact) {
        writeln!(asked, "vector\t{q:?}\t{exact:?}").unwrap();
    }
    std::fs::write(dir.join("queries.tsv"), asked).unwrap();

    let mut c = Criterion::default().configure_from_args();
    for graph in [false, true] {
        let files = packed(&sealed(DIMENSIONS, 0, rows.iter().cloned(), graph));
        let index = VersionedIndex::open(schema(DIMENSIONS), &[&files]).unwrap();
        let s = index.snapshot(ROWS).unwrap();
        if !graph {
            for (name, queries) in &texts {
                let of = |q: &Vec<String>| any(q.iter().map(|w| term(w)).collect());
                let queries: Vec<_> = queries.iter().map(of).collect();
                c.bench_function(&format!("vs_pg/{name}"), |b| {
                    b.iter(|| {
                        for q in &queries {
                            black_box(s.search(q, 10).unwrap());
                        }
                    });
                });
            }
        }
        // How many candidates, and how many clusters.
        let depths: &[(usize, usize)] = match graph {
            true => &[(10, 0), (20, 0), (40, 0), (80, 0), (160, 0), (320, 0)],
            false => &[(20, 4), (20, 8), (40, 8), (40, 16), (80, 32), (160, 64)],
        };
        for (candidates, probes) in depths {
            let find = |q: &Vec<f32>| {
                let q = KnnTarget::Float(q.clone());
                s.knn("vec", &q, 10, *candidates, *probes, None).unwrap()
            };
            let hits = near.iter().zip(&exact).map(|(q, exact)| {
                let found = find(q);
                let keys = found
                    .iter()
                    .map(|h| u64::from_be_bytes(h.key[..8].try_into().unwrap()));
                keys.filter(|k| exact.contains(k)).count()
            });
            let recall = hits.sum::<usize>() * 1_000 / (10 * QUERIES);
            let kind = if graph { "graph" } else { "clusters" };
            let name = format!("vs_pg/{kind}_{candidates}_{probes}_recall_{recall}");
            c.bench_function(&name, |b| {
                b.iter(|| near.iter().for_each(|q| drop(black_box(find(q)))));
            });
        }
    }
}

/// The ten nearest rows, by looking at all.
fn nearest(rows: &[(Vec<String>, Vec<f32>)], q: &[f32]) -> BTreeSet<u64> {
    assert_eq!(q.len(), DIMENSIONS);
    let mut all: Vec<(f32, u64)> = (0..)
        .zip(rows)
        .map(|(id, (_, v))| (distance(v, q), id))
        .collect();
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    all[..10].iter().map(|(_, id)| *id).collect()
}

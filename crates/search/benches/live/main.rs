//! What it costs to keep a full-text index up to date with commits: the CPU that rows of 50 words take
//! with an index over them, and without; and what the first search after a restart takes, with commits in
//! memory that no segment has. `scripts/search-writes-vs-pg.sh` compares it with Postgres.
//!
//! `PSCALE_LIVE_ROWS` is how many rows, `PSCALE_LIVE_TSV` a file to write them to. With `PSCALE_LIVE_BESIDE`
//! it has instead what an index as `USING gin` takes, and one that has a number and a short text beside.

#[path = "../../../store/tests/common/files.rs"]
#[allow(dead_code)]
mod cell;
#[path = "../../../store/tests/common/mod.rs"]
mod common;

use std::io::Write as _;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use lucene_codecs::field_infos::{FieldInfo, IndexOptions};
use lucene_mvcc::{Change, Document, Schema};
use pscale_search::columns::{Kind, Value};
use pscale_search::service::{Handover, Meaning, Meanings, Service, Settings};
use pscale_search::{Definition, Tasks, words};
use pscale_sim::Entropy;
use pscale_sst::KeyRange;
use pscale_store::{FileSettings, Keys, Store};
use pscale_txn::Isolation::ReadCommitted;

use cell::Cell;
use common::{DB, Seeded, begin, key, run};

#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

const INDEX: (u64, u64) = (DB, 1);
const BUCKET: u64 = 7;
/// Rows of one transaction, transactions between two times that the index takes them, and between folds:
/// 15 MiB of rows, a quarter of what a bucket waits for by default.
const ROWS: usize = 100;
const ROUND: usize = 100;
const FOLD: usize = 5 * ROUND;

/// What is indexed: texts with the places of their words, or which words a row has and beside them so many columns
/// of [`KINDS`].
#[derive(Clone, Copy, PartialEq)]
enum Of {
    Nothing,
    Texts,
    Words(usize),
}

const KINDS: [Kind; 2] = [Kind::Ordered, Kind::Equal];

struct Words(Of);

impl Meanings for Words {
    fn of(&self, _: (u64, u64), _: &[u8]) -> Option<Meaning> {
        let of = self.0;
        let read = move |key: &[u8], value: Option<&[u8]>| {
            if let Of::Words(beside) = of {
                let kinds = &KINDS[..beside];
                let Some(value) = value else {
                    return Ok(words::change(key, None, (kinds, &[])));
                };
                let mut all: Vec<&[u8]> = value.split(|&b| b == b' ').collect();
                let (number, tag) = (all.len() + value.len(), &value[..value.len().min(8)]);
                let values = [Value::Number(number as i64), Value::Bytes(tag)];
                all.sort_unstable();
                all.dedup();
                let row = Some(words::Words::Of(all));
                return Ok(words::change(key, row, (kinds, &values[..beside])));
            }
            let Some(value) = value else {
                return Ok(Change::delete(key));
            };
            let words = std::str::from_utf8(value)?.split(' ');
            let words: Vec<String> = words.map(str::to_owned).collect();
            Ok(Change::upsert(
                key,
                Document::default().with_text(0, &words),
            ))
        };
        Some(Meaning {
            definition: definition(of),
            range: range(),
            read: Arc::new(read),
        })
    }
}

/// Segments are read whole, so nothing is fetched by page.
struct NoPages;

impl Tasks for NoPages {
    fn run(&self, _: BoxFuture<'static, ()>) {
        unreachable!("no segment is paged");
    }
}

fn range() -> KeyRange {
    KeyRange {
        start: key("t"),
        end: Some(key("u")),
    }
}

fn definition(of: Of) -> Definition {
    if let Of::Words(beside) = of {
        return words::definition(&KINDS[..beside]).unwrap();
    }
    let body = FieldInfo::new("body", 0);
    let body = body.with_index_options(IndexOptions::DocsAndFreqsAndPositions);
    Definition::new(Schema::new(vec![body]).unwrap())
}

/// Rows of 50 words; the one of rank r comes about 1/r as often as the first.
fn texts(rows: usize) -> Vec<String> {
    let mut random = Entropy::new(9);
    let mut word = || {
        let part = (random.next_u64() >> 24) as f64 / (1u64 << 40) as f64;
        format!("w{}", 20_000f64.powf(part) as u64)
    };
    let row = |_| (0..50).map(|_| word()).collect::<Vec<_>>().join(" ");
    (0..rows).map(row).collect()
}

/// Seconds of CPU that this process has had.
fn cpu() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
    let after = stat.rsplit(')').next().unwrap();
    let ticks = after.split_whitespace().skip(11).take(2);
    ticks.map(|t| t.parse::<f64>().unwrap()).sum::<f64>() / 100.0
}

struct World {
    cell: Cell,
    store: Store,
    service: Service,
    of: Of,
}

fn start(cell: &mut Cell, what: Of) -> (Store, Service) {
    let mut shared = cell.shared(1);
    let of = &shared.storage;
    let service = Service::new(
        of.cache.clone(),
        of.keys.clone(),
        shared.mac.clone(),
        Arc::new(NoPages),
        Arc::new(Words(what)),
        Settings {
            pages: None,
            ..Settings::default()
        },
    );
    let indexes = service.clone();
    shared.indexes = Some(Arc::new(move |bucket| indexes.indexes(bucket)));
    let seed = (shared.random)() as u64;
    let files = FileSettings {
        shared,
        layout: cell.layout.clone(),
    };
    let keys = Keys::new(Seeded(Entropy::new(seed)));
    let (disk, clock) = (cell.disk.clone(), cell.clock.clone());
    // Whenever it is asked for.
    let mut settings = pscale_store::Settings::default();
    settings.txn.fold_bytes = 1 << 20;
    let store = Store::open_with_files(disk, keys, clock, settings, files);
    let store = store.unwrap();
    let (term, _) = store.in_this_term().unwrap();
    let handover = Handover {
        term,
        version: 1,
        indexes: (what != Of::Nothing)
            .then(|| (INDEX.1, [].into()))
            .into_iter()
            .collect(),
    };
    service.hand_over(BUCKET, INDEX.0, handover);
    (store, service)
}

impl World {
    fn new(of: Of) -> Self {
        let mut cell = Cell::default();
        cell.fold = pscale_fold::Settings::default();
        cell.cache_bytes = 256 << 20;
        cell.span_bytes = 1 << 30;
        let (store, service) = start(&mut cell, of);
        World {
            cell,
            store,
            service,
            of,
        }
    }

    async fn search(&self) {
        let index = self
            .service
            .reader(&self.store, (BUCKET, &range().start), INDEX, &|| false)
            .await;
        drop(index.unwrap());
    }

    /// Commits `texts` as rows from `first` on. The index takes them as it goes, and with `fold` is
    /// written with them.
    async fn write(&self, first: usize, texts: &[String], fold: bool) {
        for (i, some) in texts.chunks(ROWS).enumerate() {
            let txn = begin(&self.store, ReadCommitted);
            for (n, text) in (first + i * ROWS..).zip(some) {
                let key = [key("t"), (n as u64).to_be_bytes().to_vec()].concat();
                txn.write(&key, Some(text.as_bytes())).unwrap();
            }
            txn.commit().await.unwrap();
            let end = (i + 1) * ROWS >= texts.len();
            if fold && (end || i % FOLD == FOLD - 1) {
                self.store.maintain().await.unwrap();
            }
            if self.of != Of::Nothing && (end || i % ROUND == ROUND - 1) {
                self.search().await;
            }
        }
    }
}

#[expect(clippy::print_stdout, reason = "a bench tells what it measured")]
fn main() {
    let rows = std::env::var("PSCALE_LIVE_ROWS").map_or(2_000, |n| n.parse().unwrap());
    let texts = texts(rows);
    if let Ok(tsv) = std::env::var("PSCALE_LIVE_TSV") {
        let mut file = std::io::BufWriter::new(std::fs::File::create(tsv).unwrap());
        for (n, text) in texts.iter().enumerate() {
            writeln!(file, "{n}\t{text}").unwrap();
        }
    }
    let each = |s: f64| s * 1e6 / rows as f64;
    run(async {
        let all = match std::env::var_os("PSCALE_LIVE_BESIDE") {
            None => &[Of::Nothing, Of::Texts][..],
            Some(_) => &[Of::Words(0), Of::Words(2), Of::Words(0), Of::Words(2)],
        };
        for &of in all {
            let mut w = World::new(of);
            // The index is there from the start, over an empty table.
            w.store.maintain().await.unwrap();
            let from = cpu();
            w.write(0, &texts, true).await;
            let took = each(cpu() - from);
            if of == Of::Nothing {
                println!("pscale    commits without an index {took:8.1} us a row");
                let from = cpu();
                w.write(rows, &texts, false).await;
                let bare = each(cpu() - from);
                println!("pscale    and without folds        {bare:8.1} us a row");
                continue;
            }
            println!("pscale    commits with an index    {took:8.1} us a row");
            if let Of::Words(beside) = of {
                println!("pscale    of words, with {beside} columns beside");
                continue;
            }
            // A leader after this one opens the segments, and with commits that are not folded indexes those again.
            (w.store, w.service) = start(&mut w.cell, of);
            let from = cpu();
            w.search().await;
            let alone = each(cpu() - from);
            println!("pscale    opening the segments     {alone:8.1} us a row");
            let from = cpu();
            w.write(rows, &texts, false).await;
            let live = each(cpu() - from);
            (w.store, w.service) = start(&mut w.cell, of);
            let from = cpu();
            w.search().await;
            let opens = each(cpu() - from);
            println!("pscale    live, without folds      {live:8.1} us a row");
            println!("pscale    first search of another  {opens:8.1} us a row");
        }
    });
}

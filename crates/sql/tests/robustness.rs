//! AC-50: mutated statements from the oracle corpora go through parse, bind, plan and the plan
//! cache and come back as a result or an error, never a panic.
//!
//! The mutator is seeded and deterministic, so a failure reproduces: each statement is cut into
//! tokens, and each mutant drops, repeats, swaps or replaces tokens, or truncates the text.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use pscale_exec::scalar::eval::{Env, Init};
use pscale_sql::cache::{CacheKey, PlanCache};
use pscale_sql::plan::{PlanSettings, plan_with};
use pscale_sql::{Catalog, MemCatalog, Settings, bind_sql};

/// The execution settings the cache converts literals under.
const ENV: Env<'static> = Env {
    params: &[],
    init: Init::Values(&[]),
    style: &pscale_exec::scalar::Style::DEFAULT,
    now: None,
    session: None,
    budget: None,
    patterns: None,
};

/// Mutants per corpus statement; over the describe and error corpora this is ≥ 100,000.
const PER_STATEMENT: usize = 200;

/// Tokens a replacement draws from: keywords, operators, literals of every type, parameters.
const VOCAB: &[&str] = &[
    "select",
    "from",
    "where",
    "group",
    "by",
    "order",
    "having",
    "limit",
    "offset",
    "join",
    "on",
    "using",
    "left",
    "inner",
    "union",
    "and",
    "or",
    "not",
    "null",
    "true",
    "case",
    "when",
    "then",
    "else",
    "end",
    "in",
    "exists",
    "between",
    "like",
    "is",
    "distinct",
    "as",
    "cast",
    "insert",
    "into",
    "values",
    "update",
    "set",
    "delete",
    "returning",
    "default",
    "(",
    ")",
    ",",
    "*",
    "+",
    "-",
    "/",
    "%",
    "=",
    "<>",
    "<",
    ">=",
    "||",
    "::",
    ".",
    ";",
    "$1",
    "$2",
    "$0",
    "$99999",
    "0",
    "1",
    "-1",
    "2147483648",
    "9223372036854775808",
    "1.5",
    "1e400",
    "'x'",
    "''",
    "'2024-01-01'",
    "int",
    "text",
    "numeric(5,2)",
    "varchar(0)",
    "date",
    "t",
    "u",
    "v",
    "a",
    "b",
    "c",
    "x",
    "y",
    "count(*)",
    "sum(a)",
    "abs",
    "coalesce",
    "nullif",
    "\"Mixed\"",
    "s2.t",
    "e'\\\\x'",
    "U&'\\0041'",
];

/// xorshift64*: deterministic across platforms.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// Splits on whitespace and around punctuation, keeping quoted strings whole.
fn tokens(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote = false;
    for ch in sql.chars() {
        if quote {
            cur.push(ch);
            quote = ch != '\'';
            continue;
        }
        match ch {
            '\'' => {
                cur.push(ch);
                quote = true;
            }
            c if c.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            '(' | ')' | ',' | ';' => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                out.push(ch.to_string());
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn mutate(rng: &mut Rng, base: &[String]) -> String {
    let mut t = base.to_vec();
    for _ in 0..=rng.below(3) {
        let n = t.len();
        match rng.below(6) {
            0 if n > 0 => {
                t.remove(rng.below(n));
            }
            1 if n > 0 => {
                let i = rng.below(n);
                let tok = t[i].clone();
                t.insert(i, tok);
            }
            2 if n > 1 => {
                let (i, j) = (rng.below(n), rng.below(n));
                t.swap(i, j);
            }
            3 => {
                let tok = VOCAB[rng.below(VOCAB.len())].to_string();
                if n == 0 {
                    t.push(tok);
                } else {
                    let i = rng.below(n);
                    t[i] = tok;
                }
            }
            4 => {
                let tok = VOCAB[rng.below(VOCAB.len())].to_string();
                t.insert(rng.below(n + 1), tok);
            }
            _ => t.truncate(rng.below(n + 1)),
        }
    }
    t.join(" ")
}

fn statements(corpus: &str) -> (String, Vec<String>) {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/oracle")
            .join(corpus),
    )
    .expect("corpus");
    let mut parts = text.split("\n--#");
    let setup = parts.next().unwrap_or_default().to_string();
    let stmts = parts
        .filter_map(|p| p.split_once('\n').map(|(_, b)| b.trim().to_string()))
        .collect();
    (setup, stmts)
}

#[test]
fn mutated_statements_never_panic() {
    let mut catalog = MemCatalog::new();
    let mut stmts = Vec::new();
    for corpus in ["describe.sql", "errors.sql"] {
        let (setup, s) = statements(corpus);
        if corpus == "describe.sql" {
            catalog.apply_ddl(&setup).expect("setup");
        }
        stmts.extend(s);
    }
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut cache = PlanCache::new(8 << 20);
    let (mut total, mut ok, mut panics) = (0usize, 0usize, Vec::new());
    for base in &stmts {
        let toks = tokens(base);
        for _ in 0..PER_STATEMENT {
            let sql = mutate(&mut rng, &toks);
            for scs in [true, false] {
                let settings = Settings {
                    standard_conforming_strings: scs,
                    ..Settings::default()
                };
                total += 1;
                match catch_unwind(AssertUnwindSafe(|| {
                    let bound = bind_sql(&catalog, &settings, &sql, &[])?;
                    // Plan what binds, then through the cache, whose scanner and normaliser
                    // read the same text.
                    pscale_sql::plan::plan_with(&bound, &PlanSettings::default())?;
                    let key = CacheKey {
                        database: 1,
                        catalog_version: catalog.version(),
                        search_path: settings.search_path.clone(),
                        role: 10,
                        row_security: true,
                        standard_conforming_strings: scs,
                        plan: PlanSettings::default(),
                    };
                    cache
                        .plan(&catalog, &settings, &key, &sql, &ENV)
                        .map(|_| ())
                })) {
                    Ok(Ok(_)) => ok += 1,
                    Ok(Err(e)) => assert!(!e.message.is_empty(), "{sql}: an error with no message"),
                    Err(_) => panics.push(sql.clone()),
                }
            }
        }
    }
    assert!(total >= 100_000, "only {total} mutants");
    assert!(
        ok > total / 50,
        "only {ok} of {total} mutants bind: the mutator is too destructive to test the binder"
    );
    assert!(
        panics.is_empty(),
        "{} of {total} mutants panicked, first: {:?}",
        panics.len(),
        &panics[..panics.len().min(5)]
    );
}

#[test]
fn tokens_keep_quoted_strings_whole() {
    assert_eq!(
        tokens("select 'a b', f(x)"),
        ["select", "'a b'", ",", "f", "(", "x", ")"]
    );
}

/// What stands beside one another counts for no depth: neither a long list in a recursive query, nor
/// many subqueries that are unions, nor many queries of a `WITH`.
#[test]
fn a_wide_statement_is_not_a_deep_one() {
    const MANY: usize = 5_000;
    let catalog = MemCatalog::new();
    let binds = |sql: &str| {
        let bound = bind_sql(&catalog, &Settings::default(), sql, &[]);
        let plan = bound.and_then(|b| plan_with(&b, &PlanSettings::default()));
        plan.map(|_| ()).map_err(|e| e.message)
    };
    let join = |one: &dyn Fn(usize) -> String, by: &str| {
        let all: Vec<String> = (0..MANY).map(one).collect();
        all.join(by)
    };
    let list = join(&|i| i.to_string(), ", ");
    let recursive = format!(
        "with recursive r(n) as (select 1 union all select n + 1 from r where n in ({list})) \
         select n from r"
    );
    assert_eq!(binds(&recursive), Ok(()));
    let unions = join(&|_| "((select 1 union select 2 limit 1))".to_string(), ", ");
    assert_eq!(binds(&format!("values {unions}")), Ok(()));
    let queries = join(&|i| format!("w{i} as (select {i})"), ", ");
    assert_eq!(binds(&format!("with {queries} select 1")), Ok(()));
}

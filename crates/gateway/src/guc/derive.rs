//! The settings the session reads on every statement, parsed once per `SET`.

use std::sync::Arc;
use std::time::Duration;

use pscale_exec::scalar::regs::Named;
use pscale_exec::scalar::search::Configuration;
use pscale_exec::scalar::{ByteaOutput, IntervalStyle, Style, datetime::DateStyle, tz::Zone};
use pscale_sql::cache::CacheKey;
use pscale_sql::plan::PlanSettings;
use pscale_sql::utility::Level;
use pscale_syscat::{Directory, Path};

use super::table::SETTINGS;
use super::{Gucs, find, units, value};

/// The settings in the form their readers want.
#[derive(Clone, Debug)]
pub struct Derived {
    /// What binding depends on: `search_path` with `$user` in place, and
    /// `standard_conforming_strings`.
    pub bind: pscale_sql::Settings,
    /// The planner's `enable_*`.
    pub plan: PlanSettings,
    /// `pscale.share_plans`: plans are common to databases with one schema.
    pub share_plans: bool,
    /// `DateStyle`, `IntervalStyle`, `TimeZone`, `bytea_output`,
    /// `extra_float_digits` and `default_text_search_config`.
    pub style: Style,
    /// `statement_timeout`, unless 0.
    pub statement_timeout: Option<Duration>,
    /// `lock_timeout` and `deadlock_timeout`.
    pub limits: pscale_store::Limits,
    /// `default_transaction_isolation`.
    pub level: Level,
    /// `default_transaction_read_only`.
    pub read_only: bool,
    /// `default_transaction_deferrable`.
    pub deferrable: bool,
    /// `max_parallel_workers_per_gather`: the most helpers of one operator.
    pub helpers: usize,
    /// `enable_indexonlyscan`: an index answers alone what it holds.
    pub covered: bool,
    /// `pscale.auto_index`: long scans are asked which index would have helped.
    pub advised: bool,
    /// How closely a search index is looked at.
    pub look: Look,
    /// `client_min_messages` lets a `NOTICE` through.
    pub notices: bool,
    /// `client_min_messages` lets a `WARNING` through.
    pub warnings: bool,
}

/// What pgvector's settings ask of a search, at the least.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Look {
    /// `hnsw.ef_search`: how many vectors it looks at closely.
    pub depth: usize,
    /// `ivfflat.probes`: how many clusters it reads.
    pub clusters: usize,
}

/// The level that `default_transaction_isolation` names.
pub(crate) fn level(name: &str) -> Level {
    match name {
        "read uncommitted" => Level::ReadUncommitted,
        "repeatable read" => Level::RepeatableRead,
        "serializable" => Level::Serializable,
        _ => Level::ReadCommitted,
    }
}

impl Derived {
    pub(super) fn new(directory: &Arc<Directory>, text: &[Arc<str>]) -> Self {
        let get = |name: &str| find(name).map_or("", |(i, _)| &*text[i]);
        let on = |name: &str| get(name) == "on";
        let time = |name: &str| {
            let ms = units::millis(get(name));
            (ms > 0).then(|| Duration::from_millis(ms))
        };
        let path = value::split_list(get("search_path")).unwrap_or_default();
        let user_schema = |s: String| {
            if s == "$user" {
                directory.user().to_string()
            } else {
                s
            }
        };
        let messages = get("client_min_messages");
        let path: Vec<String> = path.into_iter().map(user_schema).collect();
        let names = Path::new(Arc::clone(directory), &path);
        Derived {
            bind: pscale_sql::Settings {
                search_path: path,
                standard_conforming_strings: on("standard_conforming_strings"),
            },
            plan: PlanSettings {
                indexscan: on("enable_indexscan"),
                seqscan: on("enable_seqscan"),
                hashjoin: on("enable_hashjoin"),
                nestloop: on("enable_nestloop"),
                fragments: on("pscale.fragments"),
                feedback: on("pscale.plan_feedback"),
                join_order: None,
            },
            share_plans: on("pscale.share_plans"),
            style: Style {
                date: date_style(get("DateStyle")),
                bytea: match get("bytea_output") {
                    "escape" => ByteaOutput::Escape,
                    _ => ByteaOutput::Hex,
                },
                interval: match get("IntervalStyle") {
                    "postgres_verbose" => IntervalStyle::Verbose,
                    "sql_standard" => IntervalStyle::SqlStandard,
                    "iso_8601" => IntervalStyle::Iso,
                    _ => IntervalStyle::Postgres,
                },
                zone: Zone::named(get("TimeZone").as_bytes()).unwrap_or(Zone::GMT),
                float_digits: get("extra_float_digits").parse().unwrap_or(1),
                names: Named(Some(Arc::new(names))),
                search: get("default_text_search_config")
                    .rsplit('.')
                    .next()
                    .and_then(Configuration::named)
                    .unwrap_or(Configuration::Simple),
            },
            statement_timeout: time("statement_timeout"),
            limits: pscale_store::Limits {
                session: None,
                prompt: false,
                deadlock: time("deadlock_timeout").unwrap_or(Duration::from_secs(1)),
                lock: time("lock_timeout"),
            },
            level: level(get("default_transaction_isolation")),
            read_only: on("default_transaction_read_only"),
            deferrable: on("default_transaction_deferrable"),
            helpers: get("max_parallel_workers_per_gather").parse().unwrap_or(0),
            covered: on("enable_indexonlyscan"),
            advised: get("pscale.auto_index") != "off",
            look: Look {
                depth: get("hnsw.ef_search").parse().unwrap_or(0),
                clusters: get("ivfflat.probes").parse().unwrap_or(0),
            },
            notices: !matches!(messages, "warning" | "error"),
            warnings: messages != "error",
        }
    }
}

fn date_style(text: &str) -> DateStyle {
    use pscale_exec::scalar::datetime::{DateOrder, DateOutput};
    let (format, order) = text.split_once(", ").unwrap_or(("ISO", "MDY"));
    DateStyle {
        output: match format {
            "SQL" => DateOutput::Sql,
            "Postgres" => DateOutput::Postgres,
            "German" => DateOutput::German,
            _ => DateOutput::Iso,
        },
        order: match order {
            "YMD" => DateOrder::Ymd,
            "DMY" => DateOrder::Dmy,
            _ => DateOrder::Mdy,
        },
    }
}

/// Makes `key`, but for its catalog version, what `settings` say.
pub(crate) fn follow(key: &mut CacheKey, settings: &Derived) {
    if key.search_path != settings.bind.search_path {
        key.search_path.clone_from(&settings.bind.search_path);
    }
    key.standard_conforming_strings = settings.bind.standard_conforming_strings;
    if key.plan != settings.plan {
        key.plan = settings.plan.clone();
    }
}

impl Gucs {
    /// The settings of the planner that are not the defaults (`get_explain_guc_options`).
    pub(crate) fn explained(&self) -> Vec<(String, String)> {
        let mut all = SETTINGS.iter().zip(&self.now.text).filter(|(s, v)| {
            let name = s.name;
            let of_it = ["enable_", "cpu_", "geqo", "jit", "parallel_"]
                .iter()
                .any(|p| name.starts_with(p) && !name.starts_with("jit_debug"))
                || [
                    "_page_cost",
                    "_collapse_limit",
                    "_io_concurrency",
                    "work_mem",
                ]
                .iter()
                .any(|e| name.ends_with(e))
                || name.starts_with("max_parallel_workers")
                || matches!(
                    name,
                    "search_path"
                        | "plan_cache_mode"
                        | "effective_cache_size"
                        | "constraint_exclusion"
                        | "cursor_tuple_fraction"
                        | "temp_buffers"
                );
            of_it && ***v != *s.default
        });
        all.by_ref()
            .map(|(s, v)| (s.name.to_string(), v.to_string()))
            .collect()
    }
}

//! Every setting there is, with Postgres 17's defaults and descriptions: the ones below, and in
//! `planner.tsv` those that only steer Postgres's planner or its upkeep, and pgvector's, which are
//! checked, kept and printed.

use std::sync::LazyLock;

/// What values a setting takes.
#[derive(Clone, Copy, Debug)]
pub(super) enum Kind {
    Bool,
    /// Whole milliseconds.
    Millis {
        min: i64,
    },
    /// Whole kilobytes.
    Kilobytes {
        min: i64,
    },
    /// Whole blocks of 8 kB.
    Blocks {
        min: i64,
        max: i64,
    },
    Int {
        min: i64,
        max: i64,
    },
    Real {
        min: f64,
        max: f64,
    },
    /// The same in milliseconds.
    RealMillis {
        min: f64,
        max: f64,
    },
    Enum(&'static [&'static str]),
    /// Any text, control and non-ASCII bytes escaped.
    Text,
    /// The name of a locale.
    Locale,
    SearchPath,
    DateStyle,
    TimeZone,
    Encoding,
    /// The name of a text search configuration.
    Search,
    /// `SET` is refused: a fact about the server.
    Internal,
    /// `SET` is refused: given when the server starts.
    Startup,
}

impl Kind {
    /// Whether `SET` takes several values.
    pub(super) fn is_list(self) -> bool {
        matches!(self, Kind::SearchPath | Kind::DateStyle)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Setting {
    pub(super) name: &'static str,
    pub(super) kind: Kind,
    pub(super) default: &'static str,
    pub(super) about: &'static str,
}

impl Setting {
    /// Whether `SHOW ALL` has it: `GUC_NO_SHOW_ALL` is not set.
    pub(super) fn is_listed(&self) -> bool {
        let hidden = ["default_with_oids", "is_superuser", "session_authorization"];
        !hidden.contains(&self.name)
    }
}

/// The largest whole number a setting holds.
pub(super) const INT_MAX: i64 = i32::MAX as i64;

const COST: Kind = Kind::Real {
    min: 0.0,
    max: f64::MAX,
};

const LEVELS: Kind = Kind::Enum(&[
    "serializable",
    "repeatable read",
    "read committed",
    "read uncommitted",
]);

const fn on(name: &'static str, about: &'static str) -> Setting {
    Setting {
        name,
        kind: Kind::Bool,
        default: "on",
        about,
    }
}

const fn set(
    name: &'static str,
    kind: Kind,
    default: &'static str,
    about: &'static str,
) -> Setting {
    Setting {
        name,
        kind,
        default,
        about,
    }
}

const OWN: &[Setting] = &[
    set(
        "application_name",
        Kind::Text,
        "",
        "Sets the application name to be reported in statistics and logs.",
    ),
    set(
        "block_size",
        Kind::Internal,
        "8192",
        "Shows the size of a disk block.",
    ),
    set(
        "bytea_output",
        Kind::Enum(&["escape", "hex"]),
        "hex",
        "Sets the output format for bytea.",
    ),
    on(
        "check_function_bodies",
        "Check routine bodies during CREATE FUNCTION and CREATE PROCEDURE.",
    ),
    set(
        "client_encoding",
        Kind::Encoding,
        "UTF8",
        "Sets the client's character set encoding.",
    ),
    set(
        "client_min_messages",
        Kind::Enum(&[
            "debug5", "debug4", "debug3", "debug2", "debug1", "log", "notice", "warning", "error",
        ]),
        "notice",
        "Sets the message levels that are sent to the client.",
    ),
    set(
        "cpu_tuple_cost",
        COST,
        "0.01",
        "Sets the planner's estimate of the cost of processing each tuple (row).",
    ),
    set(
        "DateStyle",
        Kind::DateStyle,
        "ISO, MDY",
        "Sets the display format for date and time values.",
    ),
    set(
        "deadlock_timeout",
        Kind::Millis { min: 1 },
        "1s",
        "Sets the time to wait on a lock before checking for deadlock.",
    ),
    set(
        "default_statistics_target",
        Kind::Int {
            min: 1,
            max: 10_000,
        },
        "100",
        "Sets the default statistics target.",
    ),
    set(
        "default_text_search_config",
        Kind::Search,
        "pg_catalog.english",
        "Sets default text search configuration.",
    ),
    set(
        "default_transaction_deferrable",
        Kind::Bool,
        "off",
        "Sets the default deferrable status of new transactions.",
    ),
    set(
        "default_transaction_isolation",
        LEVELS,
        "read committed",
        "Sets the transaction isolation level of each new transaction.",
    ),
    set(
        "default_transaction_read_only",
        Kind::Bool,
        "off",
        "Sets the default read-only status of new transactions.",
    ),
    on(
        "enable_bitmapscan",
        "Enables the planner's use of bitmap-scan plans.",
    ),
    on(
        "enable_hashagg",
        "Enables the planner's use of hashed aggregation plans.",
    ),
    on(
        "enable_hashjoin",
        "Enables the planner's use of hash join plans.",
    ),
    on(
        "enable_incremental_sort",
        "Enables the planner's use of incremental sort steps.",
    ),
    on(
        "enable_indexonlyscan",
        "Enables the planner's use of index-only-scan plans.",
    ),
    on(
        "enable_indexscan",
        "Enables the planner's use of index-scan plans.",
    ),
    on(
        "enable_material",
        "Enables the planner's use of materialization.",
    ),
    on(
        "enable_memoize",
        "Enables the planner's use of memoization.",
    ),
    on(
        "enable_mergejoin",
        "Enables the planner's use of merge join plans.",
    ),
    on(
        "enable_nestloop",
        "Enables the planner's use of nested-loop join plans.",
    ),
    on(
        "enable_seqscan",
        "Enables the planner's use of sequential-scan plans.",
    ),
    on(
        "enable_sort",
        "Enables the planner's use of explicit sort steps.",
    ),
    on(
        "escape_string_warning",
        "Warn about backslash escapes in ordinary string literals.",
    ),
    set(
        "extra_float_digits",
        Kind::Int { min: -15, max: 3 },
        "1",
        "Sets the number of digits displayed for floating-point values.",
    ),
    set(
        "from_collapse_limit",
        Kind::Int {
            min: 1,
            max: INT_MAX,
        },
        "8",
        "Sets the FROM-list size beyond which subqueries are not collapsed.",
    ),
    on("geqo", "Enables genetic query optimization."),
    set(
        "idle_in_transaction_session_timeout",
        Kind::Millis { min: 0 },
        "0",
        "Sets the maximum allowed idle time between queries, when in a transaction.",
    ),
    set(
        "in_hot_standby",
        Kind::Internal,
        "off",
        "Shows whether hot standby is currently active.",
    ),
    set(
        "integer_datetimes",
        Kind::Internal,
        "on",
        "Shows whether datetimes are integer based.",
    ),
    set(
        "IntervalStyle",
        Kind::Enum(&["postgres", "postgres_verbose", "sql_standard", "iso_8601"]),
        "postgres",
        "Sets the display format for interval values.",
    ),
    set(
        "is_superuser",
        Kind::Internal,
        "on",
        "Shows whether the current user is a superuser.",
    ),
    on("jit", "Allow JIT compilation."),
    set(
        "join_collapse_limit",
        Kind::Int {
            min: 1,
            max: INT_MAX,
        },
        "8",
        "Sets the FROM-list size beyond which JOIN constructs are not flattened.",
    ),
    set(
        "lc_messages",
        Kind::Locale,
        "C",
        "Sets the language in which messages are displayed.",
    ),
    set(
        "lc_monetary",
        Kind::Locale,
        "C",
        "Sets the locale for formatting monetary amounts.",
    ),
    set(
        "lc_numeric",
        Kind::Locale,
        "C",
        "Sets the locale for formatting numbers.",
    ),
    set(
        "lc_time",
        Kind::Locale,
        "C",
        "Sets the locale for formatting date and time values.",
    ),
    set(
        "lock_timeout",
        Kind::Millis { min: 0 },
        "0",
        "Sets the maximum allowed duration of any wait for a lock.",
    ),
    set(
        "max_connections",
        Kind::Startup,
        "100",
        "Sets the maximum number of concurrent connections.",
    ),
    set(
        "max_identifier_length",
        Kind::Internal,
        "63",
        "Shows the maximum identifier length.",
    ),
    set(
        "plan_cache_mode",
        Kind::Enum(&["auto", "force_generic_plan", "force_custom_plan"]),
        "auto",
        "Controls the planner's selection of custom or generic plan.",
    ),
    set(
        "random_page_cost",
        COST,
        "4",
        "Sets the planner's estimate of the cost of a nonsequentially fetched disk page.",
    ),
    on("row_security", "Enable row security."),
    set(
        "scram_iterations",
        Kind::Int {
            min: 1,
            max: INT_MAX,
        },
        "4096",
        "Sets the iteration count for SCRAM secret generation.",
    ),
    set(
        "search_path",
        Kind::SearchPath,
        "\"$user\", public",
        "Sets the schema search order for names that are not schema-qualified.",
    ),
    set(
        "seq_page_cost",
        COST,
        "1",
        "Sets the planner's estimate of the cost of a sequentially fetched disk page.",
    ),
    set(
        "server_encoding",
        Kind::Internal,
        "UTF8",
        "Shows the server (database) character set encoding.",
    ),
    set(
        "server_version",
        Kind::Internal,
        "17.12",
        "Shows the server version.",
    ),
    set(
        "server_version_num",
        Kind::Internal,
        "170012",
        "Shows the server version as an integer.",
    ),
    set(
        "session_authorization",
        Kind::Internal,
        "",
        "Sets the session user name.",
    ),
    on(
        "standard_conforming_strings",
        "Causes '...' strings to treat backslashes literally.",
    ),
    set(
        "statement_timeout",
        Kind::Millis { min: 0 },
        "0",
        "Sets the maximum allowed duration of any statement.",
    ),
    set(
        "synchronous_commit",
        Kind::Enum(&["local", "remote_write", "remote_apply", "on", "off"]),
        "on",
        "Sets the current transaction's synchronization level.",
    ),
    set(
        "TimeZone",
        Kind::TimeZone,
        "UTC",
        "Sets the time zone for displaying and interpreting time stamps.",
    ),
    set(
        "work_mem",
        Kind::Kilobytes { min: 64 },
        "4MB",
        "Sets the maximum memory to be used for query workspaces.",
    ),
];

/// All settings, in `SHOW ALL`'s order.
pub(super) static SETTINGS: LazyLock<Vec<Setting>> = LazyLock::new(|| {
    let planner = include_str!("planner.tsv").lines().filter_map(planner);
    let mut all: Vec<Setting> = OWN.iter().copied().chain(planner).collect();
    all.sort_by_key(|s| s.name.to_ascii_lowercase());
    all
});

/// A line of `planner.tsv`: name, kind with its bounds or words, default and description.
fn planner(line: &'static str) -> Option<Setting> {
    let mut fields = line.split('\t');
    let (name, kind) = (fields.next()?, fields.next()?);
    let (default, about) = (fields.next()?, fields.next()?);
    let (kind, rest) = kind.split_once(' ').unwrap_or((kind, ""));
    let (min, max) = rest.split_once(' ').unwrap_or((rest, ""));
    let real = |s: &str| {
        if s == "max" {
            Some(f64::MAX)
        } else {
            s.parse().ok()
        }
    };
    let kind = match kind {
        "bool" => Kind::Bool,
        "internal" => Kind::Internal,
        "timeout" => Kind::Millis { min: 0 },
        "enum" => Kind::Enum(Vec::leak(rest.split(',').collect())),
        "real" => Kind::Real {
            min: real(min)?,
            max: real(max)?,
        },
        "millis" => Kind::RealMillis {
            min: real(min)?,
            max: real(max)?,
        },
        "kilobytes" => Kind::Kilobytes {
            min: min.parse().ok()?,
        },
        "blocks" => Kind::Blocks {
            min: min.parse().ok()?,
            max: max.parse().ok()?,
        },
        _ => Kind::Int {
            min: min.parse().ok()?,
            max: max.parse().ok()?,
        },
    };
    Some(set(name, kind, default, about))
}

/// Whether Postgres has a setting `name` that pscale has not.
pub(super) fn is_missing(name: &str) -> bool {
    let all = include_str!("unsupported.txt").lines();
    all.into_iter().any(|n| n.eq_ignore_ascii_case(name))
}

/// The settings a client is told of, at startup and when they change.
pub(super) use pscale_wire::startup::REPORTED;

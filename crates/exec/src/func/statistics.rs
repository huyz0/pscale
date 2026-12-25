//! `pg_stat_get_*`: what Postgres counts of its tables, functions and databases (`pgstatfuncs.c`).
//! Nobody counts here, so these say what Postgres does with `track_counts` off: no event yet, and
//! never a time.

use super::{Entry, Run};
use crate::types::{Datum, TypeKind};

macro_rules! nothing {
    (Int8) => {
        Datum::Int8(0)
    };
    (Float8) => {
        Datum::Float8(0.0)
    };
    (TimestampTz) => {
        Datum::Null
    };
    // Null of what no event was counted for.
    ($ret:ident Null) => {
        Datum::Null
    };
}

macro_rules! uncounted {
    ($($oid:literal $name:literal ($($arg:ident)?) -> $ret:ident $(= $null:ident)?;)*) => {
        &[$(Entry {
            oid: $oid,
            name: $name,
            args: &[$(TypeKind::$arg)?],
            ret: TypeKind::$ret,
            stable: true,
            run: Run::Row(|_, _| Ok(nothing!($ret $($null)?))),
        }),*]
    };
}

pub(super) static TABLE: &[Entry] = uncounted! {
    1928 "pg_stat_get_numscans" (Oid) -> Int8;
    1929 "pg_stat_get_tuples_returned" (Oid) -> Int8;
    1930 "pg_stat_get_tuples_fetched" (Oid) -> Int8;
    1931 "pg_stat_get_tuples_inserted" (Oid) -> Int8;
    1932 "pg_stat_get_tuples_updated" (Oid) -> Int8;
    1933 "pg_stat_get_tuples_deleted" (Oid) -> Int8;
    1934 "pg_stat_get_blocks_fetched" (Oid) -> Int8;
    1935 "pg_stat_get_blocks_hit" (Oid) -> Int8;
    1942 "pg_stat_get_db_xact_commit" (Oid) -> Int8;
    1943 "pg_stat_get_db_xact_rollback" (Oid) -> Int8;
    1944 "pg_stat_get_db_blocks_fetched" (Oid) -> Int8;
    1945 "pg_stat_get_db_blocks_hit" (Oid) -> Int8;
    1972 "pg_stat_get_tuples_hot_updated" (Oid) -> Int8;
    2758 "pg_stat_get_db_tuples_returned" (Oid) -> Int8;
    2759 "pg_stat_get_db_tuples_fetched" (Oid) -> Int8;
    2760 "pg_stat_get_db_tuples_inserted" (Oid) -> Int8;
    2761 "pg_stat_get_db_tuples_updated" (Oid) -> Int8;
    2762 "pg_stat_get_db_tuples_deleted" (Oid) -> Int8;
    2769 "pg_stat_get_checkpointer_num_timed" () -> Int8;
    2770 "pg_stat_get_checkpointer_num_requested" () -> Int8;
    2771 "pg_stat_get_checkpointer_buffers_written" () -> Int8;
    2772 "pg_stat_get_bgwriter_buf_written_clean" () -> Int8;
    2773 "pg_stat_get_bgwriter_maxwritten_clean" () -> Int8;
    2781 "pg_stat_get_last_vacuum_time" (Oid) -> TimestampTz;
    2782 "pg_stat_get_last_autovacuum_time" (Oid) -> TimestampTz;
    2783 "pg_stat_get_last_analyze_time" (Oid) -> TimestampTz;
    2784 "pg_stat_get_last_autoanalyze_time" (Oid) -> TimestampTz;
    2844 "pg_stat_get_db_blk_read_time" (Oid) -> Float8;
    2845 "pg_stat_get_db_blk_write_time" (Oid) -> Float8;
    2859 "pg_stat_get_buf_alloc" () -> Int8;
    2878 "pg_stat_get_live_tuples" (Oid) -> Int8;
    2879 "pg_stat_get_dead_tuples" (Oid) -> Int8;
    2978 "pg_stat_get_function_calls" (Oid) -> Int8 = Null;
    2979 "pg_stat_get_function_total_time" (Oid) -> Float8 = Null;
    2980 "pg_stat_get_function_self_time" (Oid) -> Float8 = Null;
    3037 "pg_stat_get_xact_numscans" (Oid) -> Int8;
    3038 "pg_stat_get_xact_tuples_returned" (Oid) -> Int8;
    3039 "pg_stat_get_xact_tuples_fetched" (Oid) -> Int8;
    3040 "pg_stat_get_xact_tuples_inserted" (Oid) -> Int8;
    3041 "pg_stat_get_xact_tuples_updated" (Oid) -> Int8;
    3042 "pg_stat_get_xact_tuples_deleted" (Oid) -> Int8;
    3043 "pg_stat_get_xact_tuples_hot_updated" (Oid) -> Int8;
    3044 "pg_stat_get_xact_blocks_fetched" (Oid) -> Int8;
    3045 "pg_stat_get_xact_blocks_hit" (Oid) -> Int8;
    3046 "pg_stat_get_xact_function_calls" (Oid) -> Int8 = Null;
    3047 "pg_stat_get_xact_function_total_time" (Oid) -> Float8 = Null;
    3048 "pg_stat_get_xact_function_self_time" (Oid) -> Float8 = Null;
    3054 "pg_stat_get_vacuum_count" (Oid) -> Int8;
    3055 "pg_stat_get_autovacuum_count" (Oid) -> Int8;
    3056 "pg_stat_get_analyze_count" (Oid) -> Int8;
    3057 "pg_stat_get_autoanalyze_count" (Oid) -> Int8;
    3065 "pg_stat_get_db_conflict_tablespace" (Oid) -> Int8;
    3066 "pg_stat_get_db_conflict_lock" (Oid) -> Int8;
    3067 "pg_stat_get_db_conflict_snapshot" (Oid) -> Int8;
    3068 "pg_stat_get_db_conflict_bufferpin" (Oid) -> Int8;
    3069 "pg_stat_get_db_conflict_startup_deadlock" (Oid) -> Int8;
    3070 "pg_stat_get_db_conflict_all" (Oid) -> Int8;
    3074 "pg_stat_get_db_stat_reset_time" (Oid) -> TimestampTz;
    3075 "pg_stat_get_bgwriter_stat_reset_time" () -> TimestampTz;
    3150 "pg_stat_get_db_temp_files" (Oid) -> Int8;
    3151 "pg_stat_get_db_temp_bytes" (Oid) -> Int8;
    3152 "pg_stat_get_db_deadlocks" (Oid) -> Int8;
    3160 "pg_stat_get_checkpointer_write_time" () -> Float8;
    3161 "pg_stat_get_checkpointer_sync_time" () -> Float8;
    3177 "pg_stat_get_mod_since_analyze" (Oid) -> Int8;
    3426 "pg_stat_get_db_checksum_failures" (Oid) -> Int8 = Null;
    3428 "pg_stat_get_db_checksum_last_failure" (Oid) -> TimestampTz;
    3788 "pg_stat_get_snapshot_timestamp" () -> TimestampTz;
    5053 "pg_stat_get_ins_since_vacuum" (Oid) -> Int8;
    6185 "pg_stat_get_db_session_time" (Oid) -> Float8;
    6186 "pg_stat_get_db_active_time" (Oid) -> Float8;
    6187 "pg_stat_get_db_idle_in_transaction_time" (Oid) -> Float8;
    6188 "pg_stat_get_db_sessions" (Oid) -> Int8;
    6189 "pg_stat_get_db_sessions_abandoned" (Oid) -> Int8;
    6190 "pg_stat_get_db_sessions_fatal" (Oid) -> Int8;
    6191 "pg_stat_get_db_sessions_killed" (Oid) -> Int8;
    6217 "pg_stat_get_tuples_newpage_updated" (Oid) -> Int8;
    6218 "pg_stat_get_xact_tuples_newpage_updated" (Oid) -> Int8;
    6309 "pg_stat_get_db_conflict_logicalslot" (Oid) -> Int8;
    6310 "pg_stat_get_lastscan" (Oid) -> TimestampTz;
    6314 "pg_stat_get_checkpointer_stat_reset_time" () -> TimestampTz;
    6327 "pg_stat_get_checkpointer_restartpoints_timed" () -> Int8;
    6328 "pg_stat_get_checkpointer_restartpoints_requested" () -> Int8;
    6329 "pg_stat_get_checkpointer_restartpoints_performed" () -> Int8;
};

/// What an index build does, by its number: only those of `btree` have names (`btbuildphasename`).
pub(super) static PHASES: &[Entry] = &[Entry {
    oid: 676,
    name: "pg_indexam_progress_phasename",
    args: &[TypeKind::Oid, TypeKind::Int8],
    ret: TypeKind::Text,
    stable: false,
    run: Run::Row(|args, _| {
        let name = match args {
            [Datum::Oid(403), Datum::Int8(n)] => match n {
                1 => "initializing",
                2 => "scanning table",
                3 => "sorting live tuples",
                4 => "sorting dead tuples",
                5 => "loading tuples in tree",
                _ => return Ok(Datum::Null),
            },
            _ => return Ok(Datum::Null),
        };
        Ok(Datum::Text(name.into()))
    }),
}];

#!/usr/bin/env python3
"""Record Postgres's answers for pscale-sql's oracle tests (OQ-52, NFR-C4).

The tests compare pscale-sql against fixtures this script records from a real Postgres, so
`cargo test` needs no Postgres and a fixture whose corpus changed fails as stale.

  scripts/pg-oracle.py catalog            write crates/sql/src/pgcat/*.tsv: every type, operator
                                          and cast, and the subset's functions, from pg_catalog
  scripts/pg-oracle.py vector             write vector_*.tsv beside them, from a server that has
                                          pgvector
  scripts/pg-oracle.py record [corpus..]  run each corpus under crates/sql/tests/oracle/ and
                                          write its .json fixture beside it

The connection is libpq's, from PGORACLE (a conninfo string), default
`host=/tmp/pg17 port=5417 user=postgres dbname=postgres`. It talks to libpq through ctypes, so
it needs only the Postgres client library, which a machine running Postgres has. The server
must be Postgres 17 for fixtures that count as evidence (the spec's oracle); the script
records the server's version in each fixture and the tests print it.

A corpus is a `.sql` file of statements separated by lines holding only `--#`. The first
section is setup run once (not recorded) unless the file starts with `--# nosetup`. A section
is one statement; a leading `--# <mode>` line picks what is recorded:
  describe  result columns (name, type OID, typmod) and inferred parameter type OIDs, by
            PQprepare and PQdescribePrepared, or the error
  rows      the same plus every result row as text (NULL as null), or the error
  error     the error only (code, message, position, detail and hint when set)
  shown     how pg_get_expr writes the CHECK or DEFAULT of each line back (see `shown`)
  oper      the OID of the operator Postgres resolves for the statement's first output
            expression, read from the rule of a temporary view over it, or the error
A mode's arguments follow it; `--# describe parse` marks a statement the tests only parse.
`scripts/pg-oracle.py operators` writes the generated operator corpus (operators.sql),
`scripts/pg-oracle.py depth` the depth corpus (depth.sql), and `scripts/pg-oracle.py regress`
the corpora ported from Postgres's own regression suite (regress/*.sql, see `regress`).
A corpus runs in one transaction rolled back at its end, each statement in a savepoint rolled
back after it, so DML leaves the data as it was and a corpus leaves no table behind;
`rows` of a DML statement record its RETURNING rows and then `table <name>` after it when the
section gives `--# rows after=<table>`; `--# rows ordered` marks rows whose order the query
fixes, which the tests then compare in order.

Cannot catch: a corpus that misses a behaviour. The corpus is the review's to judge.
"""
import ctypes
import ctypes.util
import hashlib
import json
import os
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ORACLE = ROOT / "crates" / "sql" / "tests" / "oracle"
CONNINFO = os.environ.get("PGORACLE", "host=/tmp/pg17 port=5417 user=postgres dbname=postgres")

FUNCTIONS = ["abbrev", "abs", "acldefault", "acos", "acosd", "acosh", "age", "any_value",
             "array_agg", "array_append", "array_cat", "array_dims", "array_fill", "array_larger",
             "array_length", "array_lower", "array_ndims", "array_position", "array_positions",
             "array_prepend", "array_remove", "array_replace", "array_sample", "array_shuffle",
             "array_smaller", "array_to_json", "array_to_string", "array_to_tsvector",
             "array_upper", "arraycontained", "arraycontains", "arrayoverlap", "ascii", "asin",
             "asind", "asinh", "atan", "atan2", "atan2d", "atand", "atanh", "avg", "bit",
             "bit_and", "bit_count", "bit_length", "bit_or", "bit_xor", "bitand", "bitcat",
             "bitnot", "bitor", "bitshiftleft", "bitshiftright", "bitxor", "bool_and", "bool_or",
             "broadcast", "btarraycmp", "btrim", "cardinality", "cash_div_cash", "cash_div_flt4",
             "cash_div_flt8", "cash_div_int2", "cash_div_int4", "cash_div_int8", "cash_mi",
             "cash_mul_flt4", "cash_mul_flt8", "cash_mul_int2", "cash_mul_int4", "cash_mul_int8",
             "cash_pl", "cash_words", "cashlarger", "cashsmaller", "cbrt", "ceil", "ceiling",
             "char_length", "character_length", "chr", "cidr", "clock_timestamp",
             "col_description", "concat", "concat_ws", "convert", "convert_from", "convert_to",
             "corr", "cos", "cosd", "cosh", "cot", "cotd", "count", "covar_pop", "covar_samp",
             "cume_dist", "current_database", "current_schema", "current_schemas",
             "current_setting", "current_user", "currval", "date", "date_add", "date_bin",
             "date_mii", "date_part", "date_pli", "date_subtract", "date_trunc", "decode",
             "degrees", "dense_rank", "div", "encode", "erf", "erfc", "every", "exp", "extract",
             "factorial", "family", "float4send", "float8send", "floor", "flt4_mul_cash",
             "flt8_mul_cash", "format", "format_type", "gcd", "gen_random_uuid", "get_bit",
             "get_byte", "get_current_ts_config", "getdatabaseencoding",
             "has_any_column_privilege", "has_column_privilege", "has_database_privilege",
             "has_foreign_data_wrapper_privilege", "has_function_privilege",
             "has_language_privilege", "has_parameter_privilege", "has_schema_privilege",
             "has_sequence_privilege", "has_server_privilege", "has_table_privilege",
             "has_tablespace_privilege", "has_type_privilege", "host", "hostmask", "inet_merge",
             "inet_same_family", "inetand", "inetmi", "inetmi_int8", "inetnot", "inetor", "inetpl",
             "initcap", "int2_mul_cash", "int2and", "int2not", "int2or", "int2shl", "int2shr",
             "int2xor", "int4_mul_cash", "int4and", "int4not", "int4or", "int4shl", "int4shr",
             "int4xor", "int8_mul_cash", "int8and", "int8not", "int8or", "int8pl_inet", "int8shl",
             "int8shr", "int8xor", "interval", "interval_div", "interval_mi", "interval_mul",
             "interval_pl", "is_normalized", "isfinite", "json_agg", "json_agg_strict",
             "json_array_element", "json_array_element_text", "json_array_length",
             "json_build_array", "json_build_object", "json_extract_path",
             "json_extract_path_text", "json_object", "json_object_agg", "json_object_agg_strict",
             "json_object_agg_unique", "json_object_agg_unique_strict", "json_object_field",
             "json_object_field_text", "json_strip_nulls", "json_to_record", "json_to_tsvector",
             "json_typeof", "jsonb_agg", "jsonb_agg_strict", "jsonb_array_element",
             "jsonb_array_element_text", "jsonb_array_length", "jsonb_build_array",
             "jsonb_build_object", "jsonb_concat", "jsonb_contained", "jsonb_contains",
             "jsonb_delete", "jsonb_delete_path", "jsonb_exists", "jsonb_exists_all",
             "jsonb_exists_any", "jsonb_extract_path", "jsonb_extract_path_text", "jsonb_insert",
             "jsonb_object", "jsonb_object_agg", "jsonb_object_agg_strict",
             "jsonb_object_agg_unique", "jsonb_object_agg_unique_strict", "jsonb_object_field",
             "jsonb_object_field_text", "jsonb_path_exists", "jsonb_path_exists_tz",
             "jsonb_path_match", "jsonb_path_match_tz", "jsonb_path_query",
             "jsonb_path_query_array", "jsonb_path_query_array_tz", "jsonb_path_query_first",
             "jsonb_path_query_first_tz", "jsonb_path_query_tz", "jsonb_pretty", "jsonb_set",
             "jsonb_set_lax", "jsonb_strip_nulls", "jsonb_to_record", "jsonb_to_tsvector",
             "jsonb_typeof", "justify_days", "justify_hours", "justify_interval", "lastval", "lcm",
             "left", "length", "like_escape", "ln", "log", "log10", "lower", "lpad", "ltrim",
             "macaddr", "macaddr8", "macaddr8_and", "macaddr8_not", "macaddr8_or",
             "macaddr8_set7bit", "macaddr_and", "macaddr_not", "macaddr_or", "make_date",
             "make_interval", "make_time", "make_timestamp", "make_timestamptz", "masklen", "max",
             "md5", "min", "min_scale", "mod", "mode", "money", "nameconcatoid", "netmask",
             "network", "network_larger", "network_overlap", "network_smaller", "network_sub",
             "network_subeq", "network_sup", "network_supeq", "nextval", "normalize", "now",
             "num_nonnulls", "num_nulls", "numnode", "obj_description", "octet_length", "overlaps",
             "overlay", "parse_ident", "percent_rank", "percentile_cont", "percentile_disc",
             "pg_char_to_encoding", "pg_collation_is_visible", "pg_column_is_updatable",
             "pg_conversion_is_visible", "pg_database_size", "pg_encoding_max_length", "pg_encoding_to_char",
             "pg_export_snapshot",
             "pg_function_is_visible", "pg_get_constraintdef", "pg_get_expr",
             "pg_get_function_arg_default", "pg_get_function_arguments",
             "pg_get_function_identity_arguments", "pg_get_function_result", "pg_get_functiondef", "pg_get_indexdef",
             "pg_get_partition_constraintdef", "pg_get_partkeydef", "pg_get_ruledef", "pg_get_serial_sequence",
             "pg_get_statisticsobjdef", "pg_get_statisticsobjdef_columns", "pg_get_triggerdef",
             "pg_get_userbyid", "pg_get_viewdef", "pg_has_role", "pg_indexam_progress_phasename", "pg_indexes_size", "pg_is_in_recovery",
             "pg_is_other_temp_schema", "pg_my_temp_schema", "pg_opclass_is_visible",
             "pg_operator_is_visible", "pg_opfamily_is_visible", "pg_partition_root", "pg_relation_is_publishable",
             "pg_relation_is_updatable", "pg_relation_size", "pg_sequence_last_value", "pg_size_bytes",
             "pg_size_pretty", "pg_sleep", "pg_sleep_for", "pg_sleep_until",
             "pg_statistics_obj_is_visible", "pg_table_is_visible", "pg_table_size", "pg_tablespace_location", "pg_total_relation_size",
             "pg_ts_config_is_visible", "pg_ts_dict_is_visible", "pg_ts_parser_is_visible",
             "pg_ts_template_is_visible", "pg_type_is_visible", "pg_typeof", "phraseto_tsquery", "pi",
             "plainto_tsquery", "position", "pow", "power", "querytree", "quote_ident",
             "quote_literal", "quote_nullable", "radians", "random", "random_normal", "rank",
             "regexp_count", "regexp_instr", "regexp_like", "regexp_match", "regexp_replace",
             "regexp_split_to_array", "regexp_substr", "regr_avgx", "regr_avgy", "regr_count",
             "regr_intercept", "regr_r2", "regr_slope", "regr_sxx", "regr_sxy", "regr_syy",
             "repeat", "replace", "reverse", "right", "round", "row_security_active", "row_to_json", "rpad",
             "rtrim", "satisfies_hash_partition", "scale", "session_user", "set_bit", "set_byte", "set_config", "set_masklen",
             "setseed", "setval", "setweight", "sha224", "sha256", "sha384", "sha512",
             "shobj_description", "sign", "similar_escape", "similar_to_escape", "sin", "sind",
             "sinh", "split_part", "sqrt", "starts_with", "statement_timestamp", "stddev",
             "stddev_pop", "stddev_samp", "string_agg", "string_to_array", "strip", "strpos",
             "substr", "substring", "sum", "tan", "tand", "tanh", "text", "time", "timeofday",
             "timestamp", "timestamp_mi_interval", "timestamp_pl_interval", "timestamptz",
             "timetz", "timezone", "to_ascii", "to_bin", "to_char", "to_date", "to_hex", "to_json",
             "to_jsonb", "to_number", "to_oct", "to_regclass", "to_regcollation",
             "to_regnamespace", "to_regoper", "to_regoperator", "to_regproc", "to_regprocedure",
             "to_regrole", "to_regtype", "to_timestamp", "to_tsquery", "to_tsvector",
             "transaction_timestamp", "translate", "trim_array", "trim_scale", "trunc", "ts_debug",
             "ts_delete", "ts_filter", "ts_headline", "ts_lexize", "ts_match_qv", "ts_match_tq",
             "ts_match_tt", "ts_match_vq", "ts_parse", "ts_rank", "ts_rank_cd", "ts_rewrite",
             "ts_token_type", "tsq_mcontained", "tsq_mcontains", "tsquery_and", "tsquery_cmp",
             "tsquery_eq", "tsquery_ge", "tsquery_gt", "tsquery_le", "tsquery_lt", "tsquery_ne",
             "tsquery_not", "tsquery_or", "tsquery_phrase", "tsvector_cmp", "tsvector_concat",
             "tsvector_eq", "tsvector_ge", "tsvector_gt", "tsvector_le", "tsvector_lt",
             "tsvector_ne", "tsvector_to_array", "unicode_assigned", "unicode_version", "unistr",
             "upper", "uuid_extract_timestamp", "uuid_extract_version", "var_pop", "var_samp",
             "varbit", "variance", "version", "websearch_to_tsquery", "width_bucket"]


class Pq:
    """The slice of libpq the oracle needs."""

    def __init__(self, conninfo):
        name = ctypes.util.find_library("pq") or "libpq.so.5"
        lib = ctypes.CDLL(name)
        vp, cp, ci = ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int
        for fn, res, args in [
            ("PQconnectdb", vp, [cp]), ("PQstatus", ci, [vp]), ("PQerrorMessage", cp, [vp]),
            ("PQexec", vp, [vp, cp]), ("PQresultStatus", ci, [vp]), ("PQclear", None, [vp]),
            ("PQprepare", vp, [vp, cp, cp, ci, vp]), ("PQdescribePrepared", vp, [vp, cp]),
            ("PQexecPrepared", vp, [vp, cp, ci, vp, vp, vp, ci]),
            ("PQnparams", ci, [vp]), ("PQparamtype", ctypes.c_uint, [vp, ci]),
            ("PQnfields", ci, [vp]), ("PQfname", cp, [vp, ci]),
            ("PQftype", ctypes.c_uint, [vp, ci]), ("PQfmod", ci, [vp, ci]),
            ("PQntuples", ci, [vp]), ("PQgetvalue", cp, [vp, ci, ci]),
            ("PQgetisnull", ci, [vp, ci, ci]), ("PQresultErrorField", cp, [vp, ci]),
            ("PQserverVersion", ci, [vp]), ("PQfinish", None, [vp]),
        ]:
            f = getattr(lib, fn)
            f.restype, f.argtypes = res, args
        self.lib = lib
        self.conn = lib.PQconnectdb(conninfo.encode())
        if lib.PQstatus(self.conn) != 0:
            sys.exit(f"pg-oracle: cannot connect: {lib.PQerrorMessage(self.conn).decode()}")
        self.version = lib.PQserverVersion(self.conn)

    def error(self, res):
        if self.lib.PQresultStatus(res) not in (1, 2):  # COMMAND_OK, TUPLES_OK
            field = lambda c: (self.lib.PQresultErrorField(res, ord(c)) or b"").decode()
            pos = field("P")
            err = {"code": field("C"), "message": field("M"),
                   "position": int(pos) if pos else None}
            for key, c in (("detail", "D"), ("hint", "H")):
                if field(c):
                    err[key] = field(c)
            return err
        return None

    def run(self, sql):
        res = self.lib.PQexec(self.conn, sql.encode())
        err = self.error(res)
        rows = self.rows(res) if err is None else None
        self.lib.PQclear(res)
        return err, rows

    def must(self, sql):
        err, rows = self.run(sql)
        if err:
            sys.exit(f"pg-oracle: {sql!r} failed: {err}")
        return rows

    def rows(self, res):
        out = []
        for r in range(self.lib.PQntuples(res)):
            out.append([None if self.lib.PQgetisnull(res, r, c)
                        else self.lib.PQgetvalue(res, r, c).decode()
                        for c in range(self.lib.PQnfields(res))])
        return out

    def describe(self, sql):
        """Prepare unnamed with no parameter types, then describe it."""
        res = self.lib.PQprepare(self.conn, b"", sql.encode(), 0, None)
        err = self.error(res)
        self.lib.PQclear(res)
        if err:
            return err, None
        res = self.lib.PQdescribePrepared(self.conn, b"")
        d = {"columns": [[self.lib.PQfname(res, i).decode(), self.lib.PQftype(res, i),
                          self.lib.PQfmod(res, i)] for i in range(self.lib.PQnfields(res))],
             "params": [self.lib.PQparamtype(res, i) for i in range(self.lib.PQnparams(res))]}
        self.lib.PQclear(res)
        # The row type of a table has another OID at every run: `record` stands for it.
        own = ",".join({str(c[1]) for c in d["columns"] if c[1] >= 16384})
        if own:
            err, rows = self.run("select oid, case typelem when 0 then 2249 else 2287 end "
                                 f"from pg_type where oid in ({own}) and typtype = 'c' or oid in "
                                 f"({own}) and typelem in (select oid from pg_type where typtype = 'c')")
            row = {int(r[0]): int(r[1]) for r in rows or []}
            for c in d["columns"]:
                c[1] = row.get(c[1], c[1])
        return None, d


def catalog(pq, out_dir):
    """Write pg_catalog's rows the binder resolves against, as TSV, into `out_dir`.

    All operators, casts and types are written, not only the supported ones: Postgres picks an
    operator from every candidate of that name, so a missing candidate changes the answer. The
    binder refuses with 0A000 a resolution that lands on an unsupported type. Functions are the
    subset's, plus window and set-returning functions, so a refused call still has Postgres's
    result type and the rest of the statement is analysed."""
    tables = {
        "types": """select oid, typname, typcategory, typispreferred, typtype, typelem, typlen
                    from pg_type where (typtype <> 'c' or typrelid = 0) and oid < 16384
                    order by oid""",
        "operators": """select o.oid, o.oprname, o.oprkind, o.oprleft, o.oprright, o.oprresult,
                        o.oprcode::oid, o.oprcom, o.oprnegate, p.provolatile, p.proisstrict
                        from pg_operator o join pg_proc p on p.oid = o.oprcode
                        where o.oid < 16384 order by o.oid""",
        "casts": """select castsource, casttarget, castfunc, castcontext, castmethod
                    from pg_cast where oid < 16384 order by castsource, casttarget""",
        "procs": f"""select p.oid, p.proname, array_to_string(p.proargtypes::oid[], ','),
                     p.prorettype, p.prokind, p.provolatile, p.proisstrict, p.provariadic,
                     p.proretset,
                     coalesce(array_to_string(p.proargnames[1:p.pronargs], ','), ''),
                     coalesce(pg_get_expr(p.proargdefaults, 0), '') from pg_proc p
                     where (p.proname in ({",".join(f"'{n}'" for n in FUNCTIONS)})
                            or p.proname in (select proname from pg_proc where prokind = 'w')
                            or p.proname like 'pg\\_stat\\_get\\_%'
                            or p.proname in ({",".join(f"'{n}'" for n in TOLD)})
                            or p.proretset)
                     and p.pronamespace = 'pg_catalog'::regnamespace
                     or p.pronamespace = 'information_schema'::regnamespace
                        and 0 = all (select typrelid from pg_type
                                     where oid = any (p.proargtypes::oid[]))
                     order by p.oid""",
        # Every function name, so a call outside the subset is refused (0A000), not unknown.
        "procnames": """select distinct proname from pg_proc
                        where pronamespace = 'pg_catalog'::regnamespace order by 1""",
        # Every system relation, so a query of one is refused (0A000), not a missing table.
        "relnames": """select distinct relname from pg_class
                       where relnamespace in ('pg_catalog'::regnamespace,
                                              'information_schema'::regnamespace)
                       and relkind in ('r', 'v', 'm', 'p', 'f') order by 1""",
    }
    out_dir.mkdir(parents=True, exist_ok=True)
    version = f"{pq.version // 10000}.{pq.version % 10000}"
    for name, sql in tables.items():
        rows = pq.must(sql)
        text = f"# Postgres {version} pg_catalog, by scripts/pg-oracle.py catalog. Do not edit.\n"
        text += "".join("\t".join(r) + "\n" for r in rows)
        (out_dir / f"{name}.tsv").write_text(text)
        print(f"pg-oracle: {name}.tsv: {len(rows)} rows from Postgres {version}")


# Functions whose rows tell of the server, its sessions or its settings.
TOLD = """pg_available_extension_versions pg_available_extensions pg_get_keywords
pg_get_publication_tables pg_hba_file_rules pg_ident_file_mappings pg_partition_ancestors
pg_partition_tree pg_prepared_xact pg_show_all_file_settings
pg_show_all_settings pg_stat_get_archiver
pg_stat_get_progress_info pg_stat_get_subscription_stats pg_stat_get_wal""".split()


def told(pq):
    """Write crates/exec/src/sets/told.tsv: the functions of TOLD, with the columns of their rows."""
    rows = pq.must(f"""
        select oid, proname, proisstrict, proretset, array_to_string(proargtypes::oid[], ','),
        coalesce(array_to_string(proargnames[pronargs + 1:], ','), proname),
        coalesce(array_to_string(proallargtypes[pronargs + 1:], ','), prorettype::text)
        from pg_proc where proname = any ('{{{",".join(TOLD)}}}') order by oid""")
    path = ROOT / "crates/exec/src/sets/told.tsv"
    head = "# Postgres 17's pg_proc, by scripts/pg-oracle.py catalog. Do not edit.\n"
    path.write_text(head + "".join("\t".join(r) + "\n" for r in rows))
    print(f"pg-oracle: told.tsv: {len(rows)} functions")
    # What pg_settings says of the settings that the gateway has, beside their values.
    guc = ROOT / "crates/gateway/src/guc"
    missing = (guc / "unsupported.txt").read_text().split()
    rows = pq.must(f"""
        select name, coalesce(unit, ''), category, coalesce(extra_desc, ''), context, vartype,
        coalesce(min_val, ''), coalesce(max_val, ''), coalesce(array_to_string(enumvals, ','), '')
        from pg_settings where name !~ '[.]' and name <> all ('{{{",".join(missing)}}}') order by name collate "C\"""")
    (guc / "settings.tsv").write_text(
        head.replace("pg_proc", "pg_settings") + "".join("\t".join(r) + "\n" for r in rows))
    print(f"pg-oracle: settings.tsv: {len(rows)} settings")


def vector(pq, out_dir):
    """Write what the extension `vector` adds to those tables, as vector_<table>.tsv, for a server
    that has it. An extension's OIDs differ from server to server: pscale's own, which clients see
    and `crates/exec/src/func/vector.rs` runs the functions by, are given here. What only pgvector's
    other types and its index methods use is left out."""
    procs = """vector(vector,integer,boolean)
array_to_vector(integer[],integer,boolean)
array_to_vector(real[],integer,boolean)
array_to_vector(double precision[],integer,boolean)
array_to_vector(numeric[],integer,boolean)
vector_to_float4(vector,integer,boolean)
l2_distance(vector,vector)
inner_product(vector,vector)
cosine_distance(vector,vector)
l1_distance(vector,vector)
vector_dims(vector)
vector_norm(vector)
l2_normalize(vector)
subvector(vector,integer,integer)
vector_add(vector,vector)
vector_sub(vector,vector)
vector_mul(vector,vector)
vector_concat(vector,vector)
vector_lt(vector,vector)
vector_le(vector,vector)
vector_eq(vector,vector)
vector_ne(vector,vector)
vector_ge(vector,vector)
vector_gt(vector,vector)
vector_cmp(vector,vector)
vector_l2_squared_distance(vector,vector)
vector_negative_inner_product(vector,vector)
vector_spherical_distance(vector,vector)
avg(vector)
sum(vector)""".split("\n")
    operators = "<-> <#> <=> <+> + - * || < <= = <> >= >".split()
    own = {"vector": 9000, "_vector": 9001}
    types = pq.must("""select typname, oid from pg_type where typname in ('vector', '_vector')""")
    oids = {"0": 0, **{oid: own[name] for name, oid in types}}
    for n, proc in enumerate(procs):
        oids[pq.must(f"select '{proc}'::regprocedure::oid")[0][0]] = 9010 + n
    for n, op in enumerate(operators):
        oids[pq.must(f"select '{op}(vector,vector)'::regoperator::oid")[0][0]] = 9060 + n
    new = ", ".join(oids)
    tables = {
        "types": ((0, 5), f"""select oid, typname, typcategory, typispreferred, typtype, typelem,
                              typlen from pg_type where oid in ({new})"""),
        "operators": ((0, 3, 4, 5, 6, 7, 8), f"""
                      select o.oid, o.oprname, o.oprkind, o.oprleft, o.oprright, o.oprresult,
                      o.oprcode::oid, o.oprcom, o.oprnegate, p.provolatile, p.proisstrict
                      from pg_operator o join pg_proc p on p.oid = o.oprcode
                      where o.oid in ({new})"""),
        "casts": ((0, 1, 2), f"""select castsource, casttarget, castfunc, castcontext, castmethod
                                 from pg_cast where castfunc in ({new}) and castfunc >= 16384"""),
        "procs": ((0, 2, 3), f"""
                  select p.oid, p.proname, array_to_string(p.proargtypes::oid[], ','), p.prorettype,
                  p.prokind, p.provolatile, p.proisstrict, p.provariadic, p.proretset, '', ''
                  from pg_proc p where p.oid in ({new})"""),
    }
    version = pq.must("select extversion from pg_extension where extname = 'vector'")[0][0]
    for name, (columns, sql) in tables.items():
        rows = [list(r) for r in pq.must(sql) if r[0] != "0"]
        for r in rows:
            for c in columns:
                r[c] = ",".join(str(oids.get(oid, oid)) for oid in r[c].split(","))
        rows.sort(key=lambda r: [int(r[0]), int(r[1]) if name == "casts" else 0])
        text = f"# pgvector {version}, by scripts/pg-oracle.py vector. Do not edit.\n"
        text += "".join("\t".join(r) + "\n" for r in rows)
        (out_dir / f"vector_{name}.tsv").write_text(text)
        print(f"pg-oracle: vector_{name}.tsv: {len(rows)} rows")


def sections(path):
    text = path.read_text()
    parts = [p.strip("\n") for p in text.split("\n--#")]
    secs = []
    for i, p in enumerate(parts):
        if i == 0 and not text.startswith("--#"):
            secs.append(("setup", "", p))
            continue
        if i == 0:
            p = p[len("--#"):]
        head, _, body = p.partition("\n")
        mode = head.strip().split()
        secs.append((mode[0] if mode else "rows", " ".join(mode[1:]), body.strip()))
    return secs


def corpus_hash(secs):
    h = hashlib.sha256()
    for mode, args, body in secs:
        h.update(f"{mode}\0{args}\0{body}\0".encode())
    return h.hexdigest()


def shown(pq, body):
    """How Postgres writes each line's expression back: the body's first line is a table's columns,
    each other one a CHECK or a column with a DEFAULT. Plain, then pretty; of a CHECK then the
    constraint, too."""
    columns, *lines = body.splitlines()
    out = []
    for line in lines:
        pq.must(f"create table shown ({columns}, {'' if line.startswith('check') else 'x '}{line})")
        if line.startswith("check"):
            of = "conbin, conrelid, {0}), pg_get_constraintdef(oid, {0})"
            tail = "from pg_constraint where conrelid = 'shown'::regclass and contype = 'c'"
        else:
            of = "adbin, adrelid, {0})"
            tail = "from pg_attrdef where adrelid = 'shown'::regclass order by adnum desc limit 1"
        of = ", ".join("pg_get_expr(" + of.format(b) for b in ("false", "true"))
        # A default of a bare NULL is none.
        out.append([v for row in pq.must(f"select {of} {tail}") for v in row])
        pq.must("drop table shown")
    return out


def record(pq, path):
    secs = sections(path)
    pq.must("set client_min_messages = warning")
    pq.must("begin")  # the setup and every case are rolled back with the file
    cases = []
    for mode, args, body in secs:
        if mode == "setup":
            if body:
                pq.must(body)
            continue
        if mode == "nosetup":
            continue
        case = {"mode": mode, "sql": body}
        if args:
            case["args"] = args
        if mode == "shown":
            case["shown"] = shown(pq, body)
            cases.append(case)
            continue
        pq.must("savepoint oracle_case")
        if mode == "oper":
            err, _ = pq.run(f"create temp view pg_oracle_v as {body}")
            if err:
                case["error"] = err
            else:
                rule = pq.must("select ev_action from pg_rewrite "
                               "where ev_class = 'pg_oracle_v'::regclass")[0][0]
                m = re.search(r":expr \{OPEXPR :opno (\d+) .*?:opresulttype (\d+)", rule)
                case["oper"] = [int(m.group(1)), int(m.group(2))] if m else None
            pq.must("rollback to savepoint oracle_case")
            cases.append(case)
            continue
        if mode in ("describe", "rows"):
            err, d = pq.describe(body)
            if err:
                case["error"] = err
                pq.must("rollback to savepoint oracle_case")
                cases.append(case)
                continue
            case["describe"] = d
        if mode in ("rows", "error"):
            err, rows = pq.run(body)
            if err:
                case["error"] = err
            elif mode == "rows":
                case["rows"] = rows
                for a in args.split():
                    if a.startswith("after="):
                        case["after"] = pq.must(f"table {a[6:]}")
        pq.must("rollback to savepoint oracle_case")
        cases.append(case)
    pq.must("rollback")
    fixture = {"server_version": pq.version, "corpus_sha256": corpus_hash(secs),
               "cases": cases}
    out = path.with_suffix(".json")
    # One case a line, so a re-recording diffs by case.
    head = json.dumps({k: v for k, v in fixture.items() if k != "cases"}, ensure_ascii=False)
    lines = ",\n".join(json.dumps(c, ensure_ascii=False) for c in cases)
    out.write_text(head[:-1] + ', "cases": [\n' + lines + "\n]}\n")
    print(f"pg-oracle: {out.relative_to(ROOT)}: {len(cases)} cases from Postgres {pq.version}")


OPER_TYPES = ["int2", "int4", "int8", "numeric", "float4", "float8", "bool", "text",
              "varchar", "bpchar", "bytea", "date", "timestamp", "timestamptz", None]
OPER_NAMES = ["+", "-", "*", "/", "%", "=", "<>", "<", "<=", ">", ">=", "||", "~~"]


def operators(path):
    """Every binary operator of the subset over every pair of supported types and unknown."""
    lit = lambda t: "null" if t is None else f"null::{t}"
    out = ["--# nosetup"]
    for op in OPER_NAMES:
        for l in OPER_TYPES:
            for r in OPER_TYPES:
                out.append(f"--# oper\nselect {lit(l)} {op} {lit(r)}")
    path.write_text("\n".join(out) + "\n")
    print(f"pg-oracle: {path.relative_to(ROOT)}: {len(out) - 1} statements")


def depth(path):
    """AC-31: long chains and deep nesting, at the grammar's and the analyser's limits."""
    nest = lambda n, open_, close, mid="1": open_ * n + mid + close * n
    stmts = [
        "select " + " + ".join(["1"] * 1000),
        "select " + " and ".join(["true"] * 1000),
        "select " + " or ".join(["true"] * 1000),
        "select " + nest(1000, "(select ", ")"),
        "select " + nest(1000, "abs(", ")"),
        "select " + "- " * 5000 + "1",
        "select " + nest(100000, "(", ")"),
        "select " + nest(5000, "abs(", ")"),
        "select " + nest(3000, "(select ", ")"),
        "select " + " + ".join(["1"] * 5000),
        "select " + " + ".join(["1"] * 8164),
        "select " + " + ".join(["1"] * 8203),
        "select " + " + ".join(["1"] * 10000),
        "select 1" + "::int" * 19999,
        "select " + nest(3300, "(select ", ")"),
        "select " + nest(4900, "abs(", ")"),
    ]
    path.write_text("--# nosetup\n" + "".join(f"--# describe\n{s}\n" for s in stmts))
    print(f"pg-oracle: {path.relative_to(ROOT)}: {len(stmts)} statements")


REGRESS = ["errors", "select", "select_implicit", "select_having", "select_distinct",
           "select_distinct_on", "case", "insert", "update", "delete", "returning", "limit",
           "subselect", "aggregates", "expressions", "join", "union", "with", "window",
           "boolean", "int2", "int4", "int8", "float4", "float8", "numeric", "text", "strings",
           "varchar", "char", "date", "time", "timetz",
           "timestamp", "timestamptz", "interval", "horology", "numerology", "functional_deps"]
SUPPORTED = re.compile(r"^(bool|boolean|int2|smallint|int4|int|integer|int8|bigint|float4|real|"
                       r"float8|float|double precision|numeric|decimal|text|varchar|"
                       r"character varying|char|character|bpchar|date|timestamp|timestamptz|"
                       r"time|timetz|interval|time(stamp)?(\s*\(\d+\))? with(out)? time zone|bytea)(\s*\([0-9, ]+\))?$", re.I)
QUERY = re.compile(r"^\(*\s*(select|with|values|table|insert|update|delete)\b", re.I)
SIMPLE_TABLE = re.compile(r"^create\s+(temp\s+|temporary\s+)?table\s+([\w.]+)\s*\((.*)\)\s*$",
                          re.I | re.S)


class PsqlVar(str):
    """A statement that interpolates a psql variable (`:name`, `:'name'`, `:"name"`)."""


def split_sql(text):
    """Statements of a psql script, as psql splits them; psql meta-commands mark their
    statement as one to skip (None), and a statement that uses a psql variable outside its
    quotes comes back as a PsqlVar."""
    out, cur, i, n, meta, var = [], [], 0, len(text), False, False
    while i < n:
        c = text[i]
        if c == "-" and text.startswith("--", i):
            j = text.find("\n", i)
            i = n if j < 0 else j
        elif c == "/" and text.startswith("/*", i):
            depth, j = 0, i
            while j < n:
                if text.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif text.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                    if depth == 0:
                        break
                else:
                    j += 1
            i = j
        elif c in "'\"":
            j = i + 1
            while j < n and not (text[j] == c and not text.startswith(c * 2, j)):
                j += 2 if text.startswith(c * 2, j) or (c == "'" and text[j] == "\\") else 1
            cur.append(text[i:j + 1])
            i = j + 1
        elif c == "$" and (m := re.match(r"\$([A-Za-z_]\w*)?\$", text[i:])) and \
                not (cur and re.match(r"\w", cur[-1][-1:])):
            tag = m.group(0)
            j = text.find(tag, i + len(tag))
            j = n if j < 0 else j + len(tag)
            cur.append(text[i:j])
            i = j
        elif c == "\\":
            meta = True
            j = text.find("\n", i)
            i = n if j < 0 else j
            if "".join(cur).strip():
                out.append(None)
                cur, meta, var = [], False, False
        elif c == ":" and not text.startswith("::", i) and text[i - 1:i] != ":" and \
                re.match(r"['\"A-Za-z_]", text[i + 1:i + 2]):
            var = True
            cur.append(c)
            i += 1
        elif c == ";":
            stmt = "".join(cur).strip()
            out.append(None if meta else PsqlVar(stmt) if var else stmt)
            cur, meta, var, i = [], False, False, i + 1
        else:
            cur.append(c)
            i += 1
    return [s for s in out if s != ""]


def simple_table(stmt):
    """A CREATE TABLE of plain columns of supported types (what pscale's catalog loads),
    else None."""
    m = SIMPLE_TABLE.match(stmt)
    # A clause after the column list (WITH, INHERITS, PARTITION BY) lands in the last
    # column's type text, which SUPPORTED then refuses.
    if not m or re.search(r"\blike\b", m.group(3), re.I):
        return None
    for col in re.split(r",(?![^(]*\))", m.group(3)):
        words = col.split()
        if not words or words[0].lower() in ("primary", "unique", "check", "constraint", "foreign"):
            continue
        ty = re.sub(r"\b(constraint\s+\w+\s+)?(not\s+null|null|primary\s+key|unique|"
                    r"references|default\s+\S+)\b.*$", "", " ".join(words[1:]),
                    flags=re.I).strip()
        if not SUPPORTED.match(ty):
            return None
    return m.group(2).lower()


def regress(pq, src):
    """Port Postgres's regression tests for parse analysis: every query statement of each
    REGRESS file, recorded in describe mode over the suite's own tables that pscale's catalog
    can hold. The setup keeps only tables both sides accept; Postgres checks each."""
    sql_dir = Path(src) / "src" / "test" / "regress" / "sql"
    out_dir = ORACLE / "regress"
    out_dir.mkdir(exist_ok=True)
    def tables(name):
        return [(t, s) for s in split_sql((sql_dir / f"{name}.sql").read_text())
                if s and not isinstance(s, PsqlVar) and (t := simple_table(s))]
    base = tables("test_setup")
    for name in REGRESS:
        stmts = split_sql((sql_dir / f"{name}.sql").read_text())
        setup, seen = [], set()
        for t, s in base + tables(name):
            if t in seen:
                continue
            pq.must("begin")
            err, _ = pq.run(s)
            pq.must("rollback")
            if err is None:
                seen.add(t)
                setup.append(s + ";")
        queries = [s for s in stmts if s and QUERY.match(s) and len(s) < 20_000]
        uses_var = sum(isinstance(q, PsqlVar) for q in queries)
        queries = [q for q in queries if not isinstance(q, PsqlVar)]
        # The suite builds objects pscale's catalog cannot hold (views, functions, types,
        # tables of other types); a statement that fails only because one is missing tests
        # the port, not Postgres, so it is left out.
        made = {m.group(2).lower().split(".")[-1] for f in ("test_setup", "create_table", name)
                for s in split_sql((sql_dir / f"{f}.sql").read_text()) if s
                for m in [re.match(r"create\s+(?:or\s+replace\s+)?(?:temp\w*\s+|unlogged\s+|"
                                   r"materialized\s+|recursive\s+)*(?:table|view|function|"
                                   r"aggregate|type|domain|sequence|operator|procedure)\s+"
                                   r"(?:if\s+not\s+exists\s+)?([\"\w.]+\.)?\"?(\w+)", s, re.I)]
                if m}
        pq.must("begin")
        for st in setup:
            pq.must(st)
        kept = []
        for q in queries:
            pq.must("savepoint port")
            err, _ = pq.describe(q)
            pq.must("rollback to savepoint port")
            missing = err and err["code"] in ("42P01", "42883", "42704") and \
                re.match(r'(relation|function|type) "?([\w.]+)', err["message"])
            if not (missing and missing.group(2).lower().split(".")[-1] in made):
                kept.append(q)
        pq.must("rollback")
        dropped, queries = len(queries) - len(kept) + uses_var, kept
        head = (f"-- Ported from PostgreSQL 17 src/test/regress/sql/{name}.sql (PostgreSQL\n"
                f"-- Licence) by scripts/pg-oracle.py regress: its tables pscale can hold, then\n"
                f"-- each query statement, described; {dropped} left out that use a psql\n"
                f"-- variable ({uses_var}) or fail in Postgres only for an object of the suite\n"
                f"-- not ported.\n")
        body = "".join(f"--# describe\n{q}\n" for q in queries)
        path = out_dir / f"{name}.sql"
        path.write_text(head + "\n".join(setup) + "\n" + body)
        print(f"pg-oracle: {path.relative_to(ROOT)}: {len(setup)} tables, {len(queries)} statements,"
              f" {dropped} left out")


def main():
    if len(sys.argv) < 2 or sys.argv[1] not in ("catalog", "vector", "record", "operators",
                                                 "depth", "regress"):
        sys.exit(__doc__)
    if sys.argv[1] == "operators":
        operators(ORACLE / "operators.sql")
        return
    if sys.argv[1] == "depth":
        depth(ORACLE / "depth.sql")
        return
    pq = Pq(CONNINFO)
    if sys.argv[1] == "regress":
        regress(pq, sys.argv[2] if len(sys.argv) > 2 else "/opt/src/postgresql-17.12")
        return
    if sys.argv[1] in ("catalog", "vector"):
        write = {"catalog": catalog, "vector": vector}[sys.argv[1]]
        write(pq, ROOT / "crates" / "sql" / "src" / "pgcat")
        if write is catalog:
            told(pq)
        return
    paths = [Path(p).resolve() for p in sys.argv[2:]] or sorted(ORACLE.glob("*.sql"))
    for p in paths:
        record(pq, p)


if __name__ == "__main__":
    main()

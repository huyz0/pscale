/*
 * libpg_query's pg_query_scan with Postgres's standard_conforming_strings setting.
 *
 * pg_query_scan lexes with the scanner's thread-local default (on), and scanner_init copies
 * that global into the scanner, so the setting is set around the one call and restored, as
 * pg_query_parse_opts does around raw_parser. The struct layouts are pg_query.h's (17-6.x).
 */
#include <stdbool.h>
#include <stddef.h>

typedef struct {
    size_t len;
    char *data;
} PgQueryProtobuf;

typedef struct {
    PgQueryProtobuf pbuf;
    char *stderr_buffer;
    void *error;
} PgQueryScanResult;

extern __thread bool standard_conforming_strings;
PgQueryScanResult pg_query_scan(const char *input);

PgQueryScanResult pscale_sql_scan(const char *input, bool scs)
{
    PgQueryScanResult result;

    standard_conforming_strings = scs;
    result = pg_query_scan(input);
    standard_conforming_strings = true;
    return result;
}

/*
 * pg_query_parse_protobuf_opts with csrc/pack.c's linear-time packer: libpg_query's own
 * message builder (pg_query_outfuncs_protobuf.c), compiled here under a new name with its
 * two protobuf-c pack calls replaced. Everything else is libpg_query's, linked from pg_query.
 */
#define pg_query_nodes_to_protobuf pscale_sql_nodes_to_protobuf

#include "pg_query.h"
#include "pg_query_internal.h"
#include "pg_query_outfuncs.h"
#include "protobuf/pg_query.pb-c.h"

size_t pscale_pb_size(const ProtobufCMessage *msg);
size_t pscale_pb_pack(const ProtobufCMessage *msg, uint8_t *out);

#define pg_query__parse_result__get_packed_size(m) pscale_pb_size(&(m)->base)
#define pg_query__parse_result__pack(m, out) pscale_pb_pack(&(m)->base, (uint8_t *) (out))

#include "pg_query_outfuncs_protobuf.c"

PgQueryProtobufParseResult pscale_sql_parse(const char *input, int parser_options)
{
    MemoryContext ctx = NULL;
    PgQueryInternalParsetreeAndError parsetree_and_error;
    PgQueryProtobufParseResult result = {0};

    ctx = pg_query_enter_memory_context();
    parsetree_and_error = pg_query_raw_parse(input, parser_options);
    result.stderr_buffer = parsetree_and_error.stderr_buffer;
    result.error = parsetree_and_error.error;
    result.parse_tree = pscale_sql_nodes_to_protobuf(parsetree_and_error.tree);
    pg_query_exit_memory_context(ctx);
    return result;
}

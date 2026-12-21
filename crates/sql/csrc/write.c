/*
 * Writes Postgres's raw parse tree as pg_query's protobuf bytes in one pass, straight from
 * the nodes: no protobuf-c message is built and nothing is measured first.
 *
 * libpg_query's own message builder (pg_query_outfuncs_protobuf.c) is a set of WRITE_* macros
 * over a generated walk of every node type (pg_query_outfuncs_defs.c, _conds.c). This file
 * compiles the same generated walk under its own macros, which write each field's bytes.
 *
 * The buffer is written back to front: a message's fields first, then its length, which is
 * then known, then its tag. Fields therefore land in reverse order, which protobuf allows (a
 * reader merges fields in any order); repeated fields are walked from their last element so
 * that they land in order. A field is written exactly when protobuf-c would write it (proto3:
 * a zero number, false, an empty string and a null message are left out; a message that is
 * present is written even when empty), so the bytes decode to the same tree.
 *
 * Field numbers and types come from protobuf-c's descriptors, found once per macro site by
 * the field's offset in its C struct and kept in a static. The two oneofs (Node's node and
 * A_Const's val) share one offset per oneof, so their numbers come from the case enums, whose
 * values are the field numbers.
 *
 * The writer also measures the tree's nesting as the Rust side's decoder will recurse into
 * it: the depth of the deepest non-empty message, the whole result counting as one.
 */
#include "pg_query.h"
#include "pg_query_internal.h"
#include "pg_query_outfuncs.h"

#include "postgres.h"
#include <ctype.h>
#include <pthread.h>
#include <stddef.h>
#include "access/relation.h"
#include "nodes/parsenodes.h"
#include "nodes/plannodes.h"
#include "nodes/value.h"
#include "utils/datum.h"

#include "protobuf/pg_query.pb-c.h"

typedef struct {
    uint8_t *buf;
    size_t cap; /* bytes in buf */
    size_t len; /* bytes written, at the end of buf */
    unsigned depth;
    unsigned max_depth;
} W;

/* One buffer per thread, kept between statements up to 64 KiB, and freed when the thread
 * exits: a key's destructor, registered with the buffer, runs then. */
static __thread W tls;
static pthread_key_t tls_key;
static pthread_once_t tls_once = PTHREAD_ONCE_INIT;

static void tls_free(void *buf)
{
    free(buf);
    tls.buf = NULL;
    tls.cap = 0;
    tls.len = 0;
}

static void tls_key_init(void)
{
    if (pthread_key_create(&tls_key, tls_free) != 0)
        abort();
}

static void grow(W *w, size_t n)
{
    size_t cap = w->cap ? w->cap : 1024;
    while (cap - w->len < n)
        cap *= 2;
    uint8_t *b = malloc(cap);
    if (!b)
        abort();
    if (w->len)
        memcpy(b + cap - w->len, w->buf + w->cap - w->len, w->len);
    free(w->buf);
    w->buf = b;
    w->cap = cap;
    pthread_once(&tls_once, tls_key_init);
    pthread_setspecific(tls_key, b);
}

/* Room for n bytes in front of what is written; returns where they go. */
static inline uint8_t *room(W *w, size_t n)
{
    if (w->cap - w->len < n)
        grow(w, n);
    w->len += n;
    return w->buf + w->cap - w->len;
}

static inline void put_varint(W *w, uint64_t v)
{
    /* Most varints (tags, short lengths) are one byte. */
    if (v < 0x80) {
        *room(w, 1) = (uint8_t) v;
        return;
    }
    size_t n = 1;
    for (uint64_t r = v >> 7; r; r >>= 7)
        n++;
    uint8_t *p = room(w, n);
    while (v >= 0x80) {
        *p++ = (uint8_t) (v | 0x80);
        v >>= 7;
    }
    *p = (uint8_t) v;
}

static inline void put_tag(W *w, uint32_t id, unsigned wire)
{
    put_varint(w, ((uint64_t) id << 3) | wire);
}

static inline size_t enter(W *w)
{
    w->depth++;
    return w->len;
}

/* Closes the message begun at mark as field id: its length, then its tag. */
static inline void leave(W *w, size_t mark, uint32_t id)
{
    size_t n = w->len - mark;
    if (n > 0 && w->depth > w->max_depth)
        w->max_depth = w->depth;
    w->depth--;
    put_varint(w, n);
    put_tag(w, id, 2);
}

static void put_bytes(W *w, uint32_t id, const char *s, size_t n)
{
    memcpy(room(w, n), s, n);
    put_varint(w, n);
    put_tag(w, id, 2);
}

/* The non-oneof field of d at offset off. */
static const ProtobufCFieldDescriptor *field_at(const ProtobufCMessageDescriptor *d, size_t off)
{
    for (unsigned i = 0; i < d->n_fields; i++)
        if (d->fields[i].offset == off && !(d->fields[i].flags & PROTOBUF_C_FIELD_FLAG_ONEOF))
            return &d->fields[i];
    abort();
}

/* A number field: written unless zero, as protobuf-c writes the field's type. */
static void put_number(W *w, const ProtobufCFieldDescriptor *f, int64_t v)
{
    if (v == 0)
        return;
    switch (f->type) {
    case PROTOBUF_C_TYPE_ENUM:
    case PROTOBUF_C_TYPE_INT32:
        /* A negative int32 is sign-extended to ten bytes. */
        put_varint(w, (uint64_t) (int64_t) (int32_t) v);
        break;
    case PROTOBUF_C_TYPE_UINT32:
        put_varint(w, (uint32_t) v);
        break;
    case PROTOBUF_C_TYPE_INT64:
    case PROTOBUF_C_TYPE_UINT64:
        put_varint(w, (uint64_t) v);
        break;
    case PROTOBUF_C_TYPE_BOOL:
        put_varint(w, 1);
        break;
    default:
        abort();
    }
    put_tag(w, f->id, 0);
}

static void put_double(W *w, const ProtobufCFieldDescriptor *f, double v)
{
    if (f->type != PROTOBUF_C_TYPE_DOUBLE)
        abort();
    if (v == 0)
        return;
    memcpy(room(w, 8), &v, 8);
    put_tag(w, f->id, 1);
}

static void put_string(W *w, const ProtobufCFieldDescriptor *f, const char *s)
{
    if (f->type != PROTOBUF_C_TYPE_STRING)
        abort();
    if (s != NULL && *s != '\0')
        put_bytes(w, f->id, s, strlen(s));
}

/*
 * The descriptor field of `outname` in the message being written (`desc`, `out` typed as its
 * C struct), looked up once per site.
 */
#define FIELD(outname) \
    static const ProtobufCFieldDescriptor *fd_cache_; \
    const ProtobufCFieldDescriptor *fd = __atomic_load_n(&fd_cache_, __ATOMIC_RELAXED); \
    if (!fd) { \
        fd = field_at(desc, offsetof(__typeof__(*out), outname)); \
        __atomic_store_n(&fd_cache_, fd, __ATOMIC_RELAXED); \
    }

#define OUT_TYPE(typename, typename_c) \
    W *w, const ProtobufCMessageDescriptor *desc, PgQuery__##typename_c *

/* In _outNode: the oneof field for the node's type, numbered by Node's case enum. */
#define OUT_NODE(typename, typename_c, typename_underscore, typename_underscore_upcase, typename_cast, fldname) \
    { \
        size_t mark_ = enter(w); \
        _out##typename_c(w, &pg_query__##typename_underscore##__descriptor, NULL, \
                         (const typename_cast *) obj); \
        leave(w, mark_, PG_QUERY__NODE__NODE_##typename_underscore_upcase); \
    }

#define WRITE_INT_FIELD(outname, outname_json, fldname) \
    do { FIELD(outname) put_number(w, fd, (int64_t) node->fldname); } while (0);
#define WRITE_UINT_FIELD(outname, outname_json, fldname) \
    do { FIELD(outname) put_number(w, fd, (int64_t) node->fldname); } while (0);
#define WRITE_UINT64_FIELD(outname, outname_json, fldname) \
    do { FIELD(outname) put_number(w, fd, (int64_t) node->fldname); } while (0);
#define WRITE_LONG_FIELD(outname, outname_json, fldname) \
    do { FIELD(outname) put_number(w, fd, (int64_t) node->fldname); } while (0);
#define WRITE_BOOL_FIELD(outname, outname_json, fldname) \
    do { FIELD(outname) put_number(w, fd, node->fldname ? 1 : 0); } while (0);
#define WRITE_FLOAT_FIELD(outname, outname_json, fldname) \
    do { FIELD(outname) put_double(w, fd, node->fldname); } while (0);
#define WRITE_CHAR_FIELD(outname, outname_json, fldname) \
    do { \
        FIELD(outname) \
        if (node->fldname != 0) { \
            char c_[2] = {node->fldname, '\0'}; \
            put_string(w, fd, c_); \
        } \
    } while (0);
#define WRITE_STRING_FIELD(outname, outname_json, fldname) \
    do { FIELD(outname) put_string(w, fd, node->fldname); } while (0);
#define WRITE_ENUM_FIELD(typename, outname, outname_json, fldname) \
    do { FIELD(outname) put_number(w, fd, _enumToInt##typename(node->fldname)); } while (0);
#define WRITE_LIST_FIELD(outname, outname_json, fldname) \
    do { \
        FIELD(outname) \
        if (node->fldname != NULL) \
            put_nodes(w, fd->id, node->fldname); \
    } while (0);
#define WRITE_BITMAPSET_FIELD(outname, outname_json, fldname) \
    do { FIELD(outname) put_bitmapset(w, fd, node->fldname); } while (0);
#define WRITE_NODE_FIELD(outname, outname_json, fldname) \
    do { FIELD(outname) put_node(w, fd->id, &node->fldname); } while (0);
#define WRITE_NODE_PTR_FIELD(outname, outname_json, fldname) \
    do { \
        FIELD(outname) \
        if (node->fldname != NULL) \
            put_node(w, fd->id, node->fldname); \
    } while (0);
#define WRITE_SPECIFIC_NODE_FIELD(typename, typename_underscore, outname, outname_json, fldname) \
    do { \
        FIELD(outname) \
        size_t mark_ = enter(w); \
        _out##typename(w, &pg_query__##typename_underscore##__descriptor, NULL, &node->fldname); \
        leave(w, mark_, fd->id); \
    } while (0);
#define WRITE_SPECIFIC_NODE_PTR_FIELD(typename, typename_underscore, outname, outname_json, fldname) \
    do { \
        FIELD(outname) \
        if (node->fldname != NULL) { \
            size_t mark_ = enter(w); \
            _out##typename(w, &pg_query__##typename_underscore##__descriptor, NULL, node->fldname); \
            leave(w, mark_, fd->id); \
        } \
    } while (0);

static void _outNode(W *w, const void *obj);

/* A Node message as field id: present even when obj is NULL, as an empty Node. */
static void put_node(W *w, uint32_t id, const void *obj)
{
    size_t mark = enter(w);
    _outNode(w, obj);
    leave(w, mark, id);
}

/* A list as repeated Node field id, from its last element so that the elements land in order. */
static void put_nodes(W *w, uint32_t id, const List *l)
{
    for (int i = list_length(l) - 1; i >= 0; i--)
        put_node(w, id, list_nth(l, i));
}

static void put_bitmapset(W *w, const ProtobufCFieldDescriptor *f, const Bitmapset *b)
{
    if (bms_is_empty(b))
        return;
    int n = bms_num_members(b), i = 0, x = -1;
    int *m = palloc(sizeof(int) * n);
    while ((x = bms_next_member(b, x)) >= 0)
        m[i++] = x;
    if (f->flags & PROTOBUF_C_FIELD_FLAG_PACKED) {
        size_t mark = w->len;
        for (i = n - 1; i >= 0; i--)
            put_varint(w, (uint64_t) (int64_t) m[i]);
        put_varint(w, w->len - mark);
        put_tag(w, f->id, 2);
    } else {
        for (i = n - 1; i >= 0; i--) {
            put_varint(w, (uint64_t) (int64_t) m[i]);
            put_tag(w, f->id, 0);
        }
    }
    pfree(m);
}

/* List, IntList and OidList: field 1, repeated Node. */
static void _outList(W *w, const ProtobufCMessageDescriptor *desc, void *out, const List *node)
{
    put_nodes(w, 1, node);
}
#define _outIntList _outList
#define _outOidList _outList

static void _outInteger(W *w, const ProtobufCMessageDescriptor *desc, PgQuery__Integer *out,
                        const Integer *node)
{
    WRITE_INT_FIELD(ival, ival, ival);
}

static void _outFloat(W *w, const ProtobufCMessageDescriptor *desc, PgQuery__Float *out,
                      const Float *node)
{
    WRITE_STRING_FIELD(fval, fval, fval);
}

static void _outBoolean(W *w, const ProtobufCMessageDescriptor *desc, PgQuery__Boolean *out,
                        const Boolean *node)
{
    WRITE_BOOL_FIELD(boolval, boolval, boolval);
}

static void _outString(W *w, const ProtobufCMessageDescriptor *desc, PgQuery__String *out,
                       const String *node)
{
    WRITE_STRING_FIELD(sval, sval, sval);
}

static void _outBitString(W *w, const ProtobufCMessageDescriptor *desc, PgQuery__BitString *out,
                          const BitString *node)
{
    WRITE_STRING_FIELD(bsval, bsval, bsval);
}

/* A_Const: its value in the val oneof, a message present even when its contents are zero. */
static void _outAConst(W *w, const ProtobufCMessageDescriptor *desc, PgQuery__AConst *out,
                       const A_Const *node)
{
    if (!node->isnull) {
        size_t mark = enter(w);
        switch (nodeTag(&node->val.node)) {
        case T_Integer:
            _outInteger(w, &pg_query__integer__descriptor, NULL, &node->val.ival);
            leave(w, mark, PG_QUERY__A__CONST__VAL_IVAL);
            break;
        case T_Float:
            _outFloat(w, &pg_query__float__descriptor, NULL, &node->val.fval);
            leave(w, mark, PG_QUERY__A__CONST__VAL_FVAL);
            break;
        case T_Boolean:
            _outBoolean(w, &pg_query__boolean__descriptor, NULL, &node->val.boolval);
            leave(w, mark, PG_QUERY__A__CONST__VAL_BOOLVAL);
            break;
        case T_String:
            _outString(w, &pg_query__string__descriptor, NULL, &node->val.sval);
            leave(w, mark, PG_QUERY__A__CONST__VAL_SVAL);
            break;
        case T_BitString:
            _outBitString(w, &pg_query__bit_string__descriptor, NULL, &node->val.bsval);
            leave(w, mark, PG_QUERY__A__CONST__VAL_BSVAL);
            break;
        default:
            abort();
        }
    }
    WRITE_INT_FIELD(location, location, location);
    WRITE_BOOL_FIELD(isnull, isnull, isnull);
}

#include "pg_query_enum_defs.c"
#include "pg_query_outfuncs_defs.c"

/* A Node's contents: the oneof field for obj's type, or nothing for NULL. */
static void _outNode(W *w, const void *obj)
{
    if (obj == NULL)
        return;
    switch (nodeTag(obj)) {
#include "pg_query_outfuncs_conds.c"
    default:
        elog(ERROR, "could not dump unrecognized node type: %d", (int) nodeTag(obj));
    }
}

/*
 * The parse result of a raw statement list, as pg_query_nodes_to_protobuf packs it. The
 * bytes are in this thread's buffer, valid until its next call; *depth is the nesting the
 * decoder will meet.
 */
static PgQueryProtobuf write_tree(const List *stmts, unsigned *depth)
{
    W *w = &tls;
    const ProtobufCMessageDescriptor *desc = &pg_query__parse_result__descriptor;
    PgQuery__ParseResult *out = NULL;
    w->len = 0;
    w->depth = 1;
    w->max_depth = 1;
    for (int i = list_length(stmts) - 1; i >= 0; i--) {
        FIELD(stmts)
        size_t mark = enter(w);
        _outRawStmt(w, &pg_query__raw_stmt__descriptor, NULL, list_nth(stmts, i));
        leave(w, mark, fd->id);
    }
    {
        FIELD(version)
        put_number(w, fd, PG_VERSION_NUM);
    }
    *depth = w->max_depth;
    PgQueryProtobuf p = {w->len, (char *) (w->buf + w->cap - w->len)};
    return p;
}

/*
 * pg_query_parse_protobuf_opts, writing the tree with write_tree. On success parse_tree.data
 * is this thread's buffer: the caller frees the result with pscale_sql_parse_free, which
 * leaves it.
 */
PgQueryProtobufParseResult pscale_sql_parse(const char *input, int parser_options, unsigned *depth)
{
    MemoryContext ctx = NULL;
    PgQueryInternalParsetreeAndError parsetree_and_error;
    PgQueryProtobufParseResult result = {0};

    *depth = 0;
    ctx = pg_query_enter_memory_context();
    parsetree_and_error = pg_query_raw_parse(input, parser_options);
    result.stderr_buffer = parsetree_and_error.stderr_buffer;
    result.error = parsetree_and_error.error;
    if (result.error == NULL)
        result.parse_tree = write_tree(parsetree_and_error.tree, depth);
    pg_query_exit_memory_context(ctx);
    return result;
}

/* Frees what pscale_sql_parse allocated; the thread's buffer is kept up to 64 KiB. */
void pscale_sql_parse_free(PgQueryProtobufParseResult result)
{
    result.parse_tree.data = NULL;
    result.parse_tree.len = 0;
    pg_query_free_protobuf_parse_result(result);
    if (tls.cap > 65536) {
        free(tls.buf);
        pthread_setspecific(tls_key, NULL);
        tls.buf = NULL;
        tls.cap = 0;
        tls.len = 0;
    }
}

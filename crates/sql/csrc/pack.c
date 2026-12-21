/*
 * libpg_query's parse to protobuf, with a linear-time packer.
 *
 * pg_query_parse_protobuf_opts builds protobuf-c messages from the raw parse tree and packs
 * them with protobuf-c, which writes each nested message's length by measuring it again, so
 * packing costs the tree's size times its depth: 85% of a point query's parse. This file
 * compiles libpg_query's own builder (pg_query_outfuncs_protobuf.c) under a new name with the
 * pack call replaced by pscale_pb_size and pscale_pb_pack below: one pass measures every
 * message once, in pre-order, into an array; the second packs in the same order and reads
 * each length from it. The bytes are protobuf-c's, field for field (the encoding of the
 * types the parse tree uses: varint integers, enums and bools, doubles, strings, messages,
 * oneofs, packed and unpacked repeated fields); tests/parse_bytes.rs compares them.
 */
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "protobuf-c/protobuf-c.h"

/* Message sizes in pre-order: the first pass appends, the second reads in the same order. */
typedef struct {
    size_t *v;
    size_t len;
    size_t cap;
    size_t at;
} Sizes;

static __thread Sizes sizes;

static size_t varint_size(uint64_t v)
{
    size_t n = 1;
    while (v >= 0x80) {
        v >>= 7;
        n++;
    }
    return n;
}

/* protobuf-c's int32_size: a negative value is sign-extended to ten bytes. */
static size_t int32_size(int32_t v)
{
    return v < 0 ? 10 : varint_size((uint32_t) v);
}

static size_t tag_size(uint32_t id)
{
    return varint_size((uint64_t) id << 3);
}

static int is_zeroish(const ProtobufCFieldDescriptor *f, const void *m)
{
    switch (f->type) {
    case PROTOBUF_C_TYPE_BOOL:
        return *(const protobuf_c_boolean *) m == 0;
    case PROTOBUF_C_TYPE_ENUM:
    case PROTOBUF_C_TYPE_INT32:
    case PROTOBUF_C_TYPE_UINT32:
        return *(const uint32_t *) m == 0;
    case PROTOBUF_C_TYPE_INT64:
    case PROTOBUF_C_TYPE_UINT64:
        return *(const uint64_t *) m == 0;
    case PROTOBUF_C_TYPE_DOUBLE:
        return *(const double *) m == 0;
    case PROTOBUF_C_TYPE_STRING:
        return *(const char *const *) m == NULL || **(const char *const *) m == '\0';
    case PROTOBUF_C_TYPE_MESSAGE:
        return *(const void *const *) m == NULL;
    default:
        return 1;
    }
}

/* Whether the field is written at all, as protobuf-c decides it. */
static int present(const ProtobufCFieldDescriptor *f, const ProtobufCMessage *msg)
{
    const char *base = (const char *) msg;
    const void *m = base + f->offset;
    if (f->label == PROTOBUF_C_LABEL_REPEATED)
        return *(const size_t *) (base + f->quantifier_offset) != 0;
    if (f->flags & PROTOBUF_C_FIELD_FLAG_ONEOF) {
        if (*(const uint32_t *) (base + f->quantifier_offset) != f->id)
            return 0;
        if (f->type == PROTOBUF_C_TYPE_MESSAGE || f->type == PROTOBUF_C_TYPE_STRING) {
            const void *p = *(const void *const *) m;
            return p != NULL && p != f->default_value;
        }
        return 1;
    }
    if (f->label == PROTOBUF_C_LABEL_NONE)
        return !is_zeroish(f, m);
    /* Required and optional fields do not occur in the parse tree's proto3 messages. */
    abort();
}

static size_t message_size(const ProtobufCMessage *msg);

/*
 * Whether every field of d is in one oneof. Checked once per descriptor: the few descriptors
 * that pass are remembered (Node is the only one in pg_query.proto); one that fails is
 * checked again each time, which costs a scan only for messages whose first and last fields
 * are in the same oneof.
 */
static int all_one_oneof(const ProtobufCMessageDescriptor *d)
{
    static __thread const ProtobufCMessageDescriptor *known[8];
    for (unsigned i = 0; i < 8 && known[i]; i++)
        if (known[i] == d)
            return 1;
    for (unsigned i = 0; i < d->n_fields; i++)
        if (!(d->fields[i].flags & PROTOBUF_C_FIELD_FLAG_ONEOF) ||
            d->fields[i].quantifier_offset != d->fields[0].quantifier_offset)
            return 0;
    for (unsigned i = 0; i < 8; i++)
        if (!known[i]) {
            known[i] = d;
            break;
        }
    return 1;
}

/*
 * A message whose fields are all one oneof (Node, with a field per node type) writes at most
 * its selected field: found by its id instead of testing every field. Returns the selected
 * field, NULL when none is set, or the message's own fields pointer when it is not such a
 * message.
 */
static const ProtobufCFieldDescriptor *only_oneof(const ProtobufCMessage *msg)
{
    const ProtobufCMessageDescriptor *d = msg->descriptor;
    const ProtobufCFieldDescriptor *first = d->fields, *last = d->fields + d->n_fields - 1;
    if (d->n_fields < 2 || !(first->flags & PROTOBUF_C_FIELD_FLAG_ONEOF) ||
        !(last->flags & PROTOBUF_C_FIELD_FLAG_ONEOF) ||
        first->quantifier_offset != last->quantifier_offset || !all_one_oneof(d))
        return d->fields;
    uint32_t c = *(const uint32_t *) ((const char *) msg + first->quantifier_offset);
    if (c < first->id || c > last->id)
        return NULL;
    /* Ids run without gaps in Node; otherwise search. */
    const ProtobufCFieldDescriptor *f = first + (c - first->id);
    if (f->id == c)
        return present(f, msg) ? f : NULL;
    for (f = first; f <= last; f++)
        if (f->id == c)
            return present(f, msg) ? f : NULL;
    return NULL;
}

/* A value's size without its tag; a message's is measured, recorded and returned. */
static size_t value_size(const ProtobufCFieldDescriptor *f, const void *m)
{
    switch (f->type) {
    case PROTOBUF_C_TYPE_ENUM:
    case PROTOBUF_C_TYPE_INT32:
        return int32_size(*(const int32_t *) m);
    case PROTOBUF_C_TYPE_UINT32:
        return varint_size(*(const uint32_t *) m);
    case PROTOBUF_C_TYPE_INT64:
    case PROTOBUF_C_TYPE_UINT64:
        return varint_size(*(const uint64_t *) m);
    case PROTOBUF_C_TYPE_BOOL:
        return 1;
    case PROTOBUF_C_TYPE_DOUBLE:
        return 8;
    case PROTOBUF_C_TYPE_STRING: {
        const char *s = *(const char *const *) m;
        size_t n = s ? strlen(s) : 0;
        return varint_size(n) + n;
    }
    case PROTOBUF_C_TYPE_MESSAGE: {
        const ProtobufCMessage *sub = *(const ProtobufCMessage *const *) m;
        size_t n = sub ? message_size(sub) : 0;
        return varint_size(n) + n;
    }
    default:
        abort();
    }
}

static size_t elem_width(const ProtobufCFieldDescriptor *f)
{
    switch (f->type) {
    case PROTOBUF_C_TYPE_INT64:
    case PROTOBUF_C_TYPE_UINT64:
    case PROTOBUF_C_TYPE_DOUBLE:
        return 8;
    case PROTOBUF_C_TYPE_BOOL:
        return sizeof(protobuf_c_boolean);
    case PROTOBUF_C_TYPE_STRING:
    case PROTOBUF_C_TYPE_MESSAGE:
        return sizeof(void *);
    default:
        return 4;
    }
}

static size_t message_size(const ProtobufCMessage *msg)
{
    const ProtobufCMessageDescriptor *d = msg->descriptor;
    size_t slot = sizes.len, rv = 0;
    if (sizes.len == sizes.cap) {
        sizes.cap = sizes.cap ? sizes.cap * 2 : 256;
        sizes.v = realloc(sizes.v, sizes.cap * sizeof(size_t));
        if (!sizes.v)
            abort();
    }
    sizes.len++;
    const ProtobufCFieldDescriptor *one = only_oneof(msg);
    if (one != d->fields) {
        if (one)
            rv = tag_size(one->id) + value_size(one, (const char *) msg + one->offset);
        sizes.v[slot] = rv;
        return rv;
    }
    for (unsigned i = 0; i < d->n_fields; i++) {
        const ProtobufCFieldDescriptor *f = d->fields + i;
        const char *base = (const char *) msg;
        if (!present(f, msg))
            continue;
        if (f->label == PROTOBUF_C_LABEL_REPEATED) {
            size_t count = *(const size_t *) (base + f->quantifier_offset);
            const char *arr = *(const char *const *) (base + f->offset);
            size_t body = 0, w = elem_width(f);
            for (size_t j = 0; j < count; j++)
                body += value_size(f, arr + j * w);
            if (f->flags & PROTOBUF_C_FIELD_FLAG_PACKED)
                rv += tag_size(f->id) + varint_size(body) + body;
            else
                rv += tag_size(f->id) * count + body;
        } else {
            rv += tag_size(f->id) + value_size(f, base + f->offset);
        }
    }
    if (msg->n_unknown_fields)
        abort();
    sizes.v[slot] = rv;
    return rv;
}

static uint8_t *put_varint(uint8_t *out, uint64_t v)
{
    while (v >= 0x80) {
        *out++ = (uint8_t) (v | 0x80);
        v >>= 7;
    }
    *out++ = (uint8_t) v;
    return out;
}

static uint8_t *put_tag(uint8_t *out, uint32_t id, unsigned wire)
{
    return put_varint(out, ((uint64_t) id << 3) | wire);
}

static uint8_t *pack_message(const ProtobufCMessage *msg, uint8_t *out);

static unsigned wire_type(const ProtobufCFieldDescriptor *f)
{
    switch (f->type) {
    case PROTOBUF_C_TYPE_DOUBLE:
        return 1;
    case PROTOBUF_C_TYPE_STRING:
    case PROTOBUF_C_TYPE_MESSAGE:
        return 2;
    default:
        return 0;
    }
}

static uint8_t *put_value(const ProtobufCFieldDescriptor *f, const void *m, uint8_t *out)
{
    switch (f->type) {
    case PROTOBUF_C_TYPE_ENUM:
    case PROTOBUF_C_TYPE_INT32:
        return put_varint(out, (uint64_t) (int64_t) *(const int32_t *) m);
    case PROTOBUF_C_TYPE_UINT32:
        return put_varint(out, *(const uint32_t *) m);
    case PROTOBUF_C_TYPE_INT64:
    case PROTOBUF_C_TYPE_UINT64:
        return put_varint(out, *(const uint64_t *) m);
    case PROTOBUF_C_TYPE_BOOL:
        *out++ = *(const protobuf_c_boolean *) m ? 1 : 0;
        return out;
    case PROTOBUF_C_TYPE_DOUBLE:
        memcpy(out, m, 8);
        return out + 8;
    case PROTOBUF_C_TYPE_STRING: {
        const char *s = *(const char *const *) m;
        size_t n = s ? strlen(s) : 0;
        out = put_varint(out, n);
        if (n)
            memcpy(out, s, n);
        return out + n;
    }
    case PROTOBUF_C_TYPE_MESSAGE: {
        const ProtobufCMessage *sub = *(const ProtobufCMessage *const *) m;
        if (!sub)
            return put_varint(out, 0);
        out = put_varint(out, sizes.v[sizes.at]);
        return pack_message(sub, out);
    }
    default:
        abort();
    }
}

static uint8_t *pack_message(const ProtobufCMessage *msg, uint8_t *out)
{
    const ProtobufCMessageDescriptor *d = msg->descriptor;
    sizes.at++;
    const ProtobufCFieldDescriptor *one = only_oneof(msg);
    if (one != d->fields) {
        if (one) {
            out = put_tag(out, one->id, wire_type(one));
            out = put_value(one, (const char *) msg + one->offset, out);
        }
        return out;
    }
    for (unsigned i = 0; i < d->n_fields; i++) {
        const ProtobufCFieldDescriptor *f = d->fields + i;
        const char *base = (const char *) msg;
        if (!present(f, msg))
            continue;
        if (f->label == PROTOBUF_C_LABEL_REPEATED) {
            size_t count = *(const size_t *) (base + f->quantifier_offset);
            const char *arr = *(const char *const *) (base + f->offset);
            size_t w = elem_width(f);
            if (f->flags & PROTOBUF_C_FIELD_FLAG_PACKED) {
                size_t body = 0;
                for (size_t j = 0; j < count; j++)
                    body += value_size(f, arr + j * w);
                out = put_tag(out, f->id, 2);
                out = put_varint(out, body);
            }
            for (size_t j = 0; j < count; j++) {
                if (!(f->flags & PROTOBUF_C_FIELD_FLAG_PACKED))
                    out = put_tag(out, f->id, wire_type(f));
                out = put_value(f, arr + j * w, out);
            }
        } else {
            out = put_tag(out, f->id, wire_type(f));
            out = put_value(f, base + f->offset, out);
        }
    }
    return out;
}

/* The message's packed size; measures every message inside it once. */
size_t pscale_pb_size(const ProtobufCMessage *msg)
{
    sizes.len = 0;
    sizes.at = 0;
    return message_size(msg);
}

/* Packs the message measured by the last pscale_pb_size into out. */
size_t pscale_pb_pack(const ProtobufCMessage *msg, uint8_t *out)
{
    sizes.at = 0;
    size_t n = (size_t) (pack_message(msg, out) - out);
    /* A thread keeps at most 64 KiB of sizes between statements, not its largest one's. */
    if (sizes.cap > 8192) {
        free(sizes.v);
        sizes.v = NULL;
        sizes.cap = 0;
        sizes.len = 0;
    }
    return n;
}

#!/usr/bin/env python3
"""A local GCS endpoint speaking the XML API subset pscale-blob uses.

    scripts/gcs-emulator.py [--port 4443]

`object_store`'s GCS client talks the XML API (path-style `PUT/GET/HEAD/DELETE
/<bucket>/<object>` and `GET /<bucket>?list-type=2`), which fake-gcs-server
does not serve: it routes an XML PUT to its JSON upload handler and answers
400 "invalid uploadType". This server implements that subset from Google's
documentation, read 2026-12-20:

- PUT https://cloud.google.com/storage/docs/xml-api/put-object-upload, with
  `x-goog-if-generation-match` (0 = only if absent; N = only if the live
  generation is N, 412 otherwise)
  https://cloud.google.com/storage/docs/request-preconditions. Assumed, not
  documented: a non-zero generation on a missing object is 412 (no generation
  can match), and a generation that is not a number is 400. pscale-blob reports
  a failed compare-and-swap as 412 whether GCS sends 412 or 404 (OQ-47).
- GET and HEAD https://cloud.google.com/storage/docs/xml-api/get-object-download
  with `Range: bytes=a-b` and `bytes=-n` (206, `Content-Range`; 416 past the end)
- DELETE https://cloud.google.com/storage/docs/xml-api/delete-object (204, 404)
- LIST https://cloud.google.com/storage/docs/xml-api/get-bucket-list with
  `list-type=2`, `prefix`, `start-after`, `max-keys` (at most 1,000)

Every answer carries `ETag` and `x-goog-generation`; generations increase.
The buckets named on the command line exist and start empty; any other answers 404
NoSuchBucket. It is a stand-in for GCS's
documented behaviour, not GCS: `scripts/gcs.sh` runs pscale-blob's conformance
suite against it, and a run against real GCS replaces it when an account
exists. Standard library only.
"""
import argparse
import email.utils
import hashlib
import threading
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from xml.sax.saxutils import escape

LOCK = threading.Lock()
BUCKETS = {}  # bucket -> {name: (body, generation, etag, mtime)}
LAST_GENERATION = [0]


def next_generation():
    gen = max(int(time.time() * 1_000_000), LAST_GENERATION[0] + 1)
    LAST_GENERATION[0] = gen
    return gen


def error(handler, status, code, head=False):
    body = f"<?xml version='1.0' encoding='UTF-8'?><Error><Code>{code}</Code></Error>".encode()
    handler.send_response(status)
    handler.send_header("Content-Type", "application/xml")
    handler.send_header("Content-Length", "0" if head else str(len(body)))
    handler.end_headers()
    if not head:
        handler.wfile.write(body)


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def target(self):
        url = urllib.parse.urlsplit(self.path)
        parts = url.path.lstrip("/").split("/", 1)
        bucket = urllib.parse.unquote(parts[0])
        name = urllib.parse.unquote(parts[1]) if len(parts) > 1 and parts[1] else None
        return bucket, name, urllib.parse.parse_qs(url.query)

    def known(self, bucket, head=False):
        """Whether there is such a bucket; answers the request if not."""
        if bucket not in BUCKETS:
            error(self, 404, "NoSuchBucket", head)
        return bucket in BUCKETS

    def object_headers(self, obj, length):
        body, gen, etag, mtime = obj
        self.send_header("ETag", etag)
        self.send_header("x-goog-generation", str(gen))
        self.send_header("x-goog-metageneration", "1")
        self.send_header("x-goog-stored-content-length", str(len(body)))
        self.send_header("Last-Modified", email.utils.formatdate(mtime, usegmt=True))
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Length", str(length))

    def do_PUT(self):
        bucket, name, _ = self.target()
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length)
        if not self.known(bucket):
            return None
        if name is None:
            return error(self, 400, "InvalidArgument")
        want = self.headers.get("x-goog-if-generation-match")
        with LOCK:
            objects = BUCKETS[bucket]
            live = objects.get(name)
            if want is not None and not want.isdigit():
                return error(self, 400, "InvalidArgument")
            if want is not None:
                if want == "0" and live is not None:
                    return error(self, 412, "PreconditionFailed")
                if want != "0" and (live is None or str(live[1]) != want):
                    return error(self, 412, "PreconditionFailed")
            obj = (body, next_generation(), '"' + hashlib.md5(body).hexdigest() + '"', time.time())
            objects[name] = obj
        self.send_response(200)
        self.object_headers(obj, 0)
        self.end_headers()

    def read(self, head):
        bucket, name, query = self.target()
        if not self.known(bucket, head):
            return None
        if name is None:
            return self.list(bucket, query)
        with LOCK:
            obj = BUCKETS[bucket].get(name)
        if obj is None:
            return error(self, 404, "NoSuchKey", head)
        body = obj[0]
        spec = self.headers.get("Range")
        if spec is None:
            self.send_response(200)
            self.object_headers(obj, len(body))
            self.end_headers()
            if not head:
                self.wfile.write(body)
            return
        first, _, last = spec.removeprefix("bytes=").partition("-")
        if first == "":
            start, end = max(len(body) - int(last), 0), len(body) - 1
        else:
            start = int(first)
            end = min(int(last) if last else len(body) - 1, len(body) - 1)
        if start >= len(body):
            return error(self, 416, "InvalidRange", head)
        part = body[start : end + 1]
        self.send_response(206)
        self.object_headers(obj, len(part))
        self.send_header("Content-Range", f"bytes {start}-{end}/{len(body)}")
        self.end_headers()
        if not head:
            self.wfile.write(part)

    def list(self, bucket, query):
        prefix = query.get("prefix", [""])[0]
        after = query.get("start-after", [""])[0]
        limit = min(int(query.get("max-keys", ["1000"])[0]), 1000)
        with LOCK:
            names = sorted(n for n in BUCKETS[bucket] if n.startswith(prefix) and n > after)
            objs = [(n, BUCKETS[bucket][n]) for n in names[:limit]]
        truncated = len(names) > limit
        rows = "".join(
            f"<Contents><Key>{escape(n)}</Key><Generation>{o[1]}</Generation>"
            f"<LastModified>{time.strftime('%Y-%m-%dT%H:%M:%S.000Z', time.gmtime(o[3]))}</LastModified>"
            f"<ETag>{escape(o[2])}</ETag><Size>{len(o[0])}</Size></Contents>"
            for n, o in objs
        )
        token = f"<NextContinuationToken>{escape(objs[-1][0])}</NextContinuationToken>" if truncated else ""
        xml = (
            "<?xml version='1.0' encoding='UTF-8'?>"
            "<ListBucketResult xmlns='http://doc.s3.amazonaws.com/2006-03-01'>"
            f"<Name>{escape(bucket)}</Name><Prefix>{escape(prefix)}</Prefix>"
            f"<KeyCount>{len(objs)}</KeyCount><MaxKeys>{limit}</MaxKeys>"
            f"<IsTruncated>{'true' if truncated else 'false'}</IsTruncated>{token}{rows}"
            "</ListBucketResult>"
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/xml")
        self.send_header("Content-Length", str(len(xml)))
        self.end_headers()
        self.wfile.write(xml)

    def do_GET(self):
        self.read(head=False)

    def do_HEAD(self):
        self.read(head=True)

    def do_DELETE(self):
        bucket, name, _ = self.target()
        if not self.known(bucket):
            return None
        with LOCK:
            gone = BUCKETS[bucket].pop(name, None)
        if gone is None:
            return error(self, 404, "NoSuchKey")
        self.send_response(204)
        self.send_header("Content-Length", "0")
        self.end_headers()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--port", type=int, default=4443)
    parser.add_argument("buckets", nargs="+")
    args = parser.parse_args()
    BUCKETS.update((b, {}) for b in args.buckets)
    ThreadingHTTPServer(("127.0.0.1", args.port), Handler).serve_forever()


if __name__ == "__main__":
    main()

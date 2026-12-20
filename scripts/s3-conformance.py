#!/usr/bin/env python3
"""Probe an S3 endpoint for the semantics pscale's fencing rests on.

    scripts/s3-conformance.py --endpoint http://127.0.0.1:9000 \
        --access-key KEY --secret-key SECRET --bucket NAME \
        [--label rustfs-1.0.1] [--json OUT.json]

Each case sends real requests and compares what came back with what the AWS
S3 documentation says a general-purpose bucket returns
(docs/design/substrate.md section 4 cites the pages). The result is a
behaviour table, one row per case: expected, observed, and whether they
agree. It becomes the S3 fake's behaviour table once the fake exists
(docs/design/test-strategy.md section 4), so a fake that diverges from it is
a defect.

Not probed: the 409 a conditional write gets when a delete lands during it.
It needs a delete to win a race inside one request, which a client cannot
arrange; the S3 fake implements it from the documentation, and the fault
matrix of docs/design/test-strategy.md section 5 tests the caller's handling.

Not a gate: it needs a running S3 server, and the gate needs none. It runs
at a milestone, against RustFS on loopback and, when an account exists,
against real S3. Standard library only, so it runs wherever the checks do.
Exit status: 0 when every case agrees, 1 when any diverges, 2 on usage or
connection errors.
"""
import argparse
import datetime
import hashlib
import hmac
import http.client
import json
import sys
import threading
import urllib.parse
import uuid

UNSIGNED = "UNSIGNED-PAYLOAD"


class S3:
    """A minimal SigV4 client: path-style requests to one bucket."""

    def __init__(self, endpoint, access, secret, bucket, region):
        url = urllib.parse.urlsplit(endpoint)
        self.scheme, self.host = url.scheme, url.netloc
        self.access, self.secret, self.bucket, self.region = access, secret, bucket, region
        self.versioned = None  # a second client on a versioned bucket, set by main

    def _sign(self, method, path, query, headers):
        now = datetime.datetime.now(datetime.timezone.utc)
        amz_date, day = now.strftime("%Y%m%dT%H%M%SZ"), now.strftime("%Y%m%d")
        headers.update({"host": self.host, "x-amz-date": amz_date, "x-amz-content-sha256": UNSIGNED})
        signed = sorted(headers)
        canonical_headers = "".join(f"{k}:{headers[k].strip()}\n" for k in signed)
        canonical_query = "&".join(
            f"{urllib.parse.quote(k, safe='-_.~')}={urllib.parse.quote(v, safe='-_.~')}"
            for k, v in sorted(query.items()))
        request = "\n".join([method, urllib.parse.quote(path, safe="/-_.~"), canonical_query,
                             canonical_headers, ";".join(signed), UNSIGNED])
        scope = f"{day}/{self.region}/s3/aws4_request"
        to_sign = "\n".join(["AWS4-HMAC-SHA256", amz_date, scope,
                             hashlib.sha256(request.encode()).hexdigest()])
        key = f"AWS4{self.secret}".encode()
        for part in (day, self.region, "s3", "aws4_request"):
            key = hmac.new(key, part.encode(), hashlib.sha256).digest()
        sig = hmac.new(key, to_sign.encode(), hashlib.sha256).hexdigest()
        headers["authorization"] = (f"AWS4-HMAC-SHA256 Credential={self.access}/{scope}, "
                                    f"SignedHeaders={';'.join(signed)}, Signature={sig}")
        return canonical_query

    def request(self, method, key="", body=b"", query=None, headers=None):
        """One signed request; returns (status, lowercase headers, body bytes)."""
        query, headers = dict(query or {}), {k.lower(): v for k, v in (headers or {}).items()}
        path = f"/{self.bucket}" + (f"/{key}" if key else "")
        qs = self._sign(method, path, query, headers)
        conn_cls = http.client.HTTPSConnection if self.scheme == "https" else http.client.HTTPConnection
        conn = conn_cls(self.host, timeout=30)
        try:
            conn.request(method, urllib.parse.quote(path, safe="/-_.~") + (f"?{qs}" if qs else ""),
                         body=body, headers=headers)
            resp = conn.getresponse()
            return resp.status, {k.lower(): v for k, v in resp.getheaders()}, resp.read()
        finally:
            conn.close()


def fresh(prefix):
    return f"conformance/{prefix}-{uuid.uuid4().hex[:12]}"


def put(s3, key, body, **cond):
    headers = {}
    if "if_none_match" in cond:
        headers["If-None-Match"] = cond["if_none_match"]
    if "if_match" in cond:
        headers["If-Match"] = cond["if_match"]
    return s3.request("PUT", key, body, headers=headers)


def race(n, fn):
    """Run fn() on n threads released together; returns their statuses."""
    gate, out, lock = threading.Barrier(n), [], threading.Lock()

    def run():
        gate.wait()
        status = fn()[0]
        with lock:
            out.append(status)

    threads = [threading.Thread(target=run) for _ in range(n)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    return sorted(out)


# Each case returns (observed, agrees). Expected values are AWS's documented
# behaviour for general-purpose buckets; `doc` names where it is stated.
CASES = []


def case(name, expected, doc):
    def wrap(fn):
        CASES.append((name, expected, doc, fn))
        return fn
    return wrap


@case("create_absent", "200", "conditional-writes: If-None-Match succeeds when no object exists")
def create_absent(s3):
    st = put(s3, fresh("ca"), b"one", if_none_match="*")[0]
    return str(st), st == 200


@case("create_present", "412", "conditional-writes: If-None-Match returns 412 when the key exists")
def create_present(s3):
    k = fresh("cp")
    put(s3, k, b"one")
    st = put(s3, k, b"two", if_none_match="*")[0]
    body = s3.request("GET", k)[2]
    return f"{st}, body kept={body == b'one'}", st == 412 and body == b"one"


@case("cas_match", "200, new ETag", "conditional-writes: If-Match succeeds when the ETag matches")
def cas_match(s3):
    k = fresh("cm")
    etag = put(s3, k, b"v1")[1].get("etag")
    st, h, _ = put(s3, k, b"v2", if_match=etag)
    return f"{st}, etag changed={h.get('etag') != etag}", st == 200 and h.get("etag") not in (None, etag)


@case("cas_stale", "412", "conditional-writes: If-Match returns 412 when the ETag differs")
def cas_stale(s3):
    k = fresh("cs")
    old = put(s3, k, b"v1")[1].get("etag")
    put(s3, k, b"v2")
    st = put(s3, k, b"v3", if_match=old)[0]
    body = s3.request("GET", k)[2]
    return f"{st}, body kept={body == b'v2'}", st == 412 and body == b"v2"


@case("cas_missing", "404", "conditional-writes: If-Match on a missing key returns 404")
def cas_missing(s3):
    st = put(s3, fresh("cx"), b"v", if_match='"00000000000000000000000000000000"')[0]
    return str(st), st == 404


@case("race_create_16", "exactly one 200; the rest 412 (or 409)",
      "conditional-writes: of concurrent conditional writes the first to finish wins")
def race_create(s3):
    k = fresh("rc")
    sts = race(16, lambda: put(s3, k, uuid.uuid4().bytes, if_none_match="*"))
    ok = sts.count(200) == 1 and all(s in (200, 409, 412) for s in sts)
    return ",".join(map(str, sts)), ok


@case("race_cas_16", "exactly one 200; the rest 412 (or 409)",
      "conditional-writes: of concurrent conditional writes the first to finish wins")
def race_cas(s3):
    k = fresh("rx")
    etag = put(s3, k, b"base")[1].get("etag")
    sts = race(16, lambda: put(s3, k, uuid.uuid4().bytes, if_match=etag))
    ok = sts.count(200) == 1 and all(s in (200, 409, 412) for s in sts)
    return ",".join(map(str, sts)), ok


@case("read_after_write", "GET returns the new bytes; HEAD ETag equals the PUT's",
      "S3 consistency model: strong read-after-write for PUT and DELETE")
def read_after_write(s3):
    k = fresh("rw")
    put(s3, k, b"old")
    etag = put(s3, k, b"new")[1].get("etag")
    body = s3.request("GET", k)[2]
    head = s3.request("HEAD", k)[1].get("etag")
    return f"body new={body == b'new'}, etag equal={head == etag}", body == b"new" and head == etag


@case("ranged_get", "206 with exactly the requested bytes", "GetObject: Range header, RFC 9110")
def ranged_get(s3):
    k, data = fresh("rg"), bytes(range(256)) * 4
    put(s3, k, data)
    st, h, body = s3.request("GET", k, headers={"Range": "bytes=100-131"})
    return f"{st}, {len(body)} bytes", st == 206 and body == data[100:132]


@case("range_past_end", "416", "GetObject: a range starting past the end is unsatisfiable")
def range_past_end(s3):
    k = fresh("rp")
    put(s3, k, b"short")
    st = s3.request("GET", k, headers={"Range": "bytes=100-200"})[0]
    return str(st), st == 416


@case("get_if_none_match", "304", "GetObject: If-None-Match with the current ETag")
def get_if_none_match(s3):
    k = fresh("gn")
    etag = put(s3, k, b"x")[1].get("etag")
    st = s3.request("GET", k, headers={"If-None-Match": etag})[0]
    return str(st), st == 304


@case("get_if_match_stale", "412", "GetObject: If-Match with a stale ETag")
def get_if_match_stale(s3):
    k = fresh("gm")
    old = put(s3, k, b"a")[1].get("etag")
    put(s3, k, b"b")
    st = s3.request("GET", k, headers={"If-Match": old})[0]
    return str(st), st == 412


def start_upload(s3, key, parts):
    """Starts a multipart upload and uploads its parts; returns (upload id, part ETags)."""
    st, _, body = s3.request("POST", key, query={"uploads": ""})
    if st != 200:
        raise RuntimeError(f"CreateMultipartUpload answered {st}")
    upload = body.split(b"<UploadId>")[1].split(b"</UploadId>")[0].decode()
    etags = [s3.request("PUT", key, part, query={"partNumber": str(i), "uploadId": upload})[1].get("etag")
             for i, part in enumerate(parts, 1)]
    return upload, etags


def complete_upload(s3, key, upload, etags, **cond):
    xml = "<CompleteMultipartUpload>" + "".join(
        f"<Part><PartNumber>{i}</PartNumber><ETag>{e}</ETag></Part>" for i, e in enumerate(etags, 1)
    ) + "</CompleteMultipartUpload>"
    headers = {}
    if "if_none_match" in cond:
        headers["If-None-Match"] = cond["if_none_match"]
    return s3.request("POST", key, xml.encode(), query={"uploadId": upload}, headers=headers)


def multipart(s3, key, parts, **cond):
    upload, etags = start_upload(s3, key, parts)
    return complete_upload(s3, key, upload, etags, **cond)


FIVE_MIB = 5 * 1024 * 1024


@case("multipart_etag", "ETag ends in -2 for two parts",
      "Checking object integrity: a multipart ETag is not an MD5 of the object and ends in -<parts>")
def multipart_etag(s3):
    k = fresh("me")
    st = multipart(s3, k, [b"a" * FIVE_MIB, b"b"])[0]
    etag = s3.request("HEAD", k)[1].get("etag", "")
    return f"{st}, {etag}", st == 200 and etag.strip('"').endswith("-2")


@case("multipart_if_none_match_present", "412",
      "conditional-writes: CompleteMultipartUpload with If-None-Match fails when the key exists")
def multipart_present(s3):
    k = fresh("mp")
    put(s3, k, b"there")
    st = multipart(s3, k, [b"a" * FIVE_MIB, b"b"], if_none_match="*")[0]
    body = s3.request("GET", k)[2]
    return f"{st}, body kept={body == b'there'}", st == 412 and body == b"there"


@case("multipart_in_progress_invisible", "PUT 200 while an upload is open, then its completion 412",
      "conditional-writes: in-progress multipart uploads are invisible to the condition; the completion is checked")
def multipart_in_progress(s3):
    k = fresh("mi")
    upload, etags = start_upload(s3, k, [b"a" * FIVE_MIB, b"b"])
    put_st = put(s3, k, b"winner", if_none_match="*")[0]
    done = complete_upload(s3, k, upload, etags, if_none_match="*")[0]
    body = s3.request("GET", k)[2]
    return (f"PUT {put_st}, complete {done}, body kept={body == b'winner'}",
            put_st == 200 and done == 412 and body == b"winner")


@case("versioned_delete_marker_is_absent", "200",
      "conditional-writes: on a versioned bucket If-None-Match sees only the current version; a delete marker is absent")
def versioned_delete_marker(s3):
    v = s3.versioned
    if v is None:
        return "error: no versioned bucket (enabling versioning failed)", False
    k = fresh("vd")
    put(v, k, b"x")
    d = v.request("DELETE", k)[0]
    st = put(v, k, b"y", if_none_match="*")[0]
    return f"delete {d}, then {st}", d == 204 and st == 200


@case("delete_then_create", "204 then 200", "conditional-writes: If-None-Match succeeds once the key is deleted")
def delete_then_create(s3):
    k = fresh("dc")
    put(s3, k, b"x")
    d = s3.request("DELETE", k)[0]
    st = put(s3, k, b"y", if_none_match="*")[0]
    return f"{d} then {st}", d == 204 and st == 200


@case("list_after_put", "the new key is listed", "S3 consistency model: LIST is strongly consistent")
def list_after_put(s3):
    k = fresh("lp")
    put(s3, k, b"x")
    body = s3.request("GET", query={"list-type": "2", "prefix": k})[2]
    listed = f"<Key>{k}</Key>".encode() in body
    return f"listed={listed}", listed


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--endpoint", required=True)
    ap.add_argument("--access-key", required=True)
    ap.add_argument("--secret-key", required=True)
    ap.add_argument("--bucket", required=True)
    ap.add_argument("--region", default="us-east-1")
    ap.add_argument("--label", default="unlabelled")
    ap.add_argument("--json")
    args = ap.parse_args()
    s3 = S3(args.endpoint, args.access_key, args.secret_key, args.bucket, args.region)
    try:
        st = s3.request("HEAD")[0]
        if st == 404:
            st = s3.request("PUT")[0]
        if st not in (200, 204):
            print(f"s3-conformance: bucket {args.bucket} unusable (HTTP {st})", file=sys.stderr)
            return 2
    except OSError as e:
        print(f"s3-conformance: cannot reach {args.endpoint}: {e}", file=sys.stderr)
        return 2
    s3.versioned = S3(args.endpoint, args.access_key, args.secret_key, args.bucket + "-versioned", args.region)
    vconf = b"<VersioningConfiguration><Status>Enabled</Status></VersioningConfiguration>"
    try:
        if s3.versioned.request("HEAD")[0] == 404:
            s3.versioned.request("PUT")
        if s3.versioned.request("PUT", body=vconf, query={"versioning": ""})[0] != 200:
            s3.versioned = None
    except OSError:
        s3.versioned = None
    rows = []
    for name, expected, doc, fn in CASES:
        try:
            observed, agrees = fn(s3)
        except Exception as e:  # a crash in one case is that case's result
            observed, agrees = f"error: {e!r}", False
        rows.append({"case": name, "expected": expected, "observed": observed,
                     "agrees": agrees, "aws_doc": doc})
        print(f"{'ok  ' if agrees else 'DIFF'} {name:34} expected {expected:42} observed {observed}")
    if args.json:
        with open(args.json, "w", encoding="utf-8") as f:
            json.dump({"label": args.label, "cases": rows}, f, indent=2)
            f.write("\n")
    diverged = sum(not r["agrees"] for r in rows)
    print(f"s3-conformance: {args.label}: {len(rows) - diverged}/{len(rows)} cases agree with AWS's documented behaviour")
    return 1 if diverged else 0


if __name__ == "__main__":
    sys.exit(main())

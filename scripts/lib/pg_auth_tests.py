"""Postgres 17's SCRAM authentication tests, ported for pscale-wire.

The cases of src/test/authentication/t/001_password.pl (the scram-sha-256
section, its require_auth checks and the bad password) and all of
002_saslprep.pl, each a libpq connection with the outcome and, where the
Perl test checks one, the error Postgres's test expects. pg_hba.conf, md5,
plain password and .pgpass cases are left out: pscale offers SCRAM only and
has no pg_hba.conf. The roles are those of crates/wire/src/testkit/pipeline.rs.

    python3 pg_auth_tests.py <libpq.so> <host> <port>
"""

import ctypes
import re
import sys

# (connection string, PGPASSWORD, expect success, stderr pattern on failure).
# 001_password.pl, "For scram-sha-256 method".
PASSWORD = [
    ("user=scram_role", "pass", True, None),
    ("user=scram_role_iter", "pass", True, None),
    ("user=md5_role", "pass", False, None),
    ("user=scram_role require_auth=scram-sha-256", "pass", True, None),
    ("user=scram_role require_auth=!none", "pass", True, None),
    ("user=scram_role require_auth=password,scram-sha-256,md5", "pass", True, None),
    ("user=scram_role require_auth=password", "pass", False,
     r'authentication method requirement "password" failed: server requested SASL authentication'),
    ("user=scram_role require_auth=md5", "pass", False,
     r'authentication method requirement "md5" failed: server requested SASL authentication'),
    ("user=scram_role require_auth=none", "pass", False,
     r'authentication method requirement "none" failed: server requested SASL authentication'),
    ("user=scram_role require_auth=!scram-sha-256", "pass", False,
     r"server requested SASL authentication"),
    ("user=scram_role require_auth=!password,!md5,!scram-sha-256", "pass", False,
     r"server requested SASL authentication"),
    ("user=scram_role", "badpass", False, None),
    # "Authentication tests with specific HBA policies on roles", SCRAM case.
    ("user=regress_regression_group", "pass", True, None),
    ("user=scram,role", "pass", True, None),
]

# 002_saslprep.pl: test_login(role, password, expected).
SASLPREP = [
    ("saslpreptest1_role", b"I\xc2\xadX", True),
    ("saslpreptest1_role", b"\xe2\x85\xa8", True),
    ("saslpreptest1_role", b"ix", False),
    ("saslpreptest4a_role", b"a", True),
    ("saslpreptest4a_role", b"\xc2\xaa", True),
    ("saslpreptest4b_role", b"a", True),
    ("saslpreptest4b_role", b"\xc2\xaa", True),
    ("saslpreptest6_role", b"foo\x07bar", True),
    ("saslpreptest6_role", b"foobar", False),
    ("saslpreptest7_role", b"foo\xd8\xa71bar", True),
    ("saslpreptest7_role", b"foo1\xd8\xa7bar", False),
    ("saslpreptest7_role", b"foobar", False),
]


def main():
    lib = ctypes.CDLL(sys.argv[1])
    lib.PQconnectdbParams.restype = ctypes.c_void_p
    lib.PQconnectdbParams.argtypes = [
        ctypes.POINTER(ctypes.c_char_p), ctypes.POINTER(ctypes.c_char_p), ctypes.c_int]
    lib.PQstatus.argtypes = [ctypes.c_void_p]
    lib.PQerrorMessage.restype = ctypes.c_char_p
    lib.PQerrorMessage.argtypes = [ctypes.c_void_p]
    lib.PQfinish.argtypes = [ctypes.c_void_p]
    host, port = sys.argv[2].encode(), sys.argv[3].encode()

    def connect(conninfo, password):
        pairs = [(b"host", host), (b"port", port), (b"dbname", b"postgres"),
                 (b"password", password)]
        for item in conninfo.split():
            key, value = item.split("=", 1)
            pairs.append((key.encode(), value.encode()))
        keys = (ctypes.c_char_p * (len(pairs) + 1))(*[k for k, _ in pairs], None)
        values = (ctypes.c_char_p * (len(pairs) + 1))(*[v for _, v in pairs], None)
        conn = lib.PQconnectdbParams(keys, values, 0)
        ok = lib.PQstatus(conn) == 0
        err = lib.PQerrorMessage(conn).decode("utf-8", "replace")
        lib.PQfinish(conn)
        return ok, err

    cases = [(f"001_password: {c}, password {p}", c, p.encode(), ok, pat)
             for c, p, ok, pat in PASSWORD]
    cases += [(f"002_saslprep: {r}, password {p!r}", f"user={r}", p, ok, None)
              for r, p, ok in SASLPREP]
    failed = 0
    for name, conninfo, password, expect, pattern in cases:
        ok, err = connect(conninfo, password)
        bad = ok != expect or (pattern is not None and not re.search(pattern, err))
        print(("FAIL " if bad else "ok   ") + name + ("" if ok else f": {err.strip()}"))
        failed += bad
    print(f"pg_auth_tests: {len(cases) - failed} of {len(cases)} as Postgres's tests expect")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()

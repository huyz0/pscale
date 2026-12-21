"""A raw Postgres protocol client for scripts/wire-baseline.sh: runs
`SELECT a, b, c, d FROM t` through the extended protocol, all results in one
format, a number of times, over a Unix socket with trust authentication."""
import socket
import struct
import sys


def msg(tag, body):
    return tag + struct.pack("!I", len(body) + 4) + body


def read_until_ready(s, buf):
    while True:
        while len(buf) < 5 or len(buf) < 1 + struct.unpack("!I", buf[1:5])[0]:
            chunk = s.recv(1 << 16)
            if not chunk:
                raise SystemExit("server closed")
            buf += chunk
        n = struct.unpack("!I", buf[1:5])[0]
        tag, body, buf = buf[:1], buf[5:1 + n], buf[1 + n:]
        if tag == b"E":
            raise SystemExit("error: %r" % body)
        if tag == b"Z":
            return buf


def main():
    sock_dir, port, fmt, times = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
    s = socket.socket(socket.AF_UNIX)
    s.connect("%s/.s.PGSQL.%s" % (sock_dir, port))
    body = struct.pack("!I", 196608) + b"user\0postgres\0database\0postgres\0\0"
    s.sendall(struct.pack("!I", len(body) + 4) + body)
    buf = read_until_ready(s, b"")
    s.sendall(msg(b"P", b"q\0SELECT a, b, c, d FROM t\0\0\0") + msg(b"S", b""))
    buf = read_until_ready(s, buf)
    run = msg(b"B", b"\0q\0\0\0\0\0\0\x01" + struct.pack("!h", fmt)) + msg(b"E", b"\0\0\0\0\0") + msg(b"S", b"")
    for _ in range(times):
        s.sendall(run)
        buf = read_until_ready(s, buf)
    s.sendall(msg(b"X", b""))
    s.close()


main()

//! The oracle conversations: fixed scripts of client messages, each named
//! after the behaviour it pins. Adding one means recording its transcript
//! against Postgres 17 (`scripts/wire-oracle.sh --record`).

use super::fe::{cstr, msg};

#[path = "pipeline.rs"]
mod pipeline;
#[path = "queries.rs"]
mod queries;

/// How long to keep reading replies.
#[derive(Clone, Copy, Debug)]
pub enum Until {
    /// This many `ReadyForQuery` messages.
    Ready(usize),
    /// This many messages of any kind.
    Count(usize),
    /// The server closes the connection.
    Closed,
}

/// One step of a conversation.
pub enum Act {
    /// Send these bytes, shown in the transcript under this label.
    Send(String, Vec<u8>),
    /// Read replies.
    Read(Until),
    /// Read the one-byte answer to `SSLRequest` or `GSSENCRequest`.
    Byte,
    /// Authenticate with SCRAM-SHA-256 and this password.
    Scram(&'static str),
    /// Send `CancelRequest` for this session from a second connection.
    CancelFromAnotherConnection { wrong_key: bool },
    /// Read raw bytes until the server closes: for replies that are not
    /// protocol 3 messages.
    Raw,
    /// Wait, so the statement being cancelled is running.
    Pause(u64),
}

fn send(label: &str, bytes: Vec<u8>) -> Act {
    Act::Send(label.into(), bytes)
}

fn startup_bytes(version: u32, params: &[(&str, &str)]) -> Vec<u8> {
    let mut b = version.to_be_bytes().to_vec();
    for (k, v) in params {
        b.extend(cstr(k));
        b.extend(cstr(v));
    }
    b.push(0);
    let mut m = ((b.len() + 4) as u32).to_be_bytes().to_vec();
    m.extend(b);
    m
}

fn startup(params: &[(&str, &str)]) -> Act {
    let label = params
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(" ");
    send(
        &format!("StartupMessage 3.0 {label}"),
        startup_bytes(0x0003_0000, params),
    )
}

const LOGIN: [(&str, &str); 2] = [("user", "postgres"), ("database", "postgres")];

/// Starts and authenticates a session, reading up to its first `ReadyForQuery`.
fn login() -> Vec<Act> {
    vec![
        startup(&LOGIN),
        Act::Scram("secret"),
        Act::Read(Until::Ready(1)),
    ]
}

fn q(sql: &str) -> Act {
    send(&format!("Query {sql:?}"), msg(b'Q', &cstr(sql)))
}

fn parse_bytes(name: &str, sql: &str, types: &[u32]) -> Vec<u8> {
    let mut b = cstr(name);
    b.extend(cstr(sql));
    b.extend((types.len() as u16).to_be_bytes());
    types.iter().for_each(|t| b.extend(t.to_be_bytes()));
    msg(b'P', &b)
}

fn parse(name: &str, sql: &str, types: &[u32]) -> Act {
    send(
        &format!("Parse {name:?} {sql:?} {types:?}"),
        parse_bytes(name, sql, types),
    )
}

fn bind_bytes(
    portal: &str,
    stmt: &str,
    pf: &[i16],
    params: &[Option<&[u8]>],
    rf: &[i16],
) -> Vec<u8> {
    let mut b = cstr(portal);
    b.extend(cstr(stmt));
    b.extend((pf.len() as u16).to_be_bytes());
    pf.iter().for_each(|f| b.extend(f.to_be_bytes()));
    b.extend((params.len() as u16).to_be_bytes());
    for p in params {
        match p {
            None => b.extend((-1i32).to_be_bytes()),
            Some(v) => {
                b.extend((v.len() as i32).to_be_bytes());
                b.extend_from_slice(v);
            }
        }
    }
    b.extend((rf.len() as u16).to_be_bytes());
    rf.iter().for_each(|f| b.extend(f.to_be_bytes()));
    msg(b'B', &b)
}

fn bind(portal: &str, stmt: &str, pf: &[i16], params: &[Option<&[u8]>], rf: &[i16]) -> Act {
    send(
        &format!("Bind {portal:?} {stmt:?} formats={pf:?} params={params:?} results={rf:?}"),
        bind_bytes(portal, stmt, pf, params, rf),
    )
}

fn execute(portal: &str, max: i32) -> Act {
    let mut b = cstr(portal);
    b.extend(max.to_be_bytes());
    send(&format!("Execute {portal:?} {max}"), msg(b'E', &b))
}

fn describe(kind: u8, name: &str) -> Act {
    let mut b = vec![kind];
    b.extend(cstr(name));
    send(
        &format!("Describe {} {name:?}", kind as char),
        msg(b'D', &b),
    )
}

fn close(kind: u8, name: &str) -> Act {
    let mut b = vec![kind];
    b.extend(cstr(name));
    send(&format!("Close {} {name:?}", kind as char), msg(b'C', &b))
}

fn sync() -> Act {
    send("Sync", msg(b'S', &[]))
}

fn ready(n: usize) -> Act {
    Act::Read(Until::Ready(n))
}

const EDGE: &str = "SELECT 32767::int2 AS a, (-2147483648)::int4 AS b, 9223372036854775807::int8 AS c, false AS d, 'h\u{e9}llo'::text AS e, '\\x00ff'::bytea AS f, 1.5e300::float8 AS g, NULL::text AS h";
const EDGE2: &str = "SELECT (-32768)::int2 AS a, 2147483647::int4 AS b, (-9223372036854775808)::int8 AS c, true AS d, ''::text AS e, ''::bytea AS f, '-0'::float8 AS g, 'NaN'::float8 AS h";

/// Every conversation, by name.
pub fn conversations() -> Vec<(&'static str, Vec<Act>)> {
    let mut v: Vec<(&'static str, Vec<Act>)> = Vec::new();

    // AC-1: startup with the parameters drivers send.
    v.push((
        "startup_drivers",
        vec![
            startup(&[
                ("user", "postgres"),
                ("database", "postgres"),
                ("application_name", "psql"),
                ("client_encoding", "UTF8"),
                ("DateStyle", "ISO"),
                ("TimeZone", "Etc/UTC"),
                ("extra_float_digits", "2"),
            ]),
            Act::Scram("secret"),
            ready(1),
            q("SELECT 1"),
            ready(1),
        ],
    ));
    v.push((
        "startup_unknown_parameter",
        vec![
            startup(&[
                ("user", "postgres"),
                ("database", "postgres"),
                ("no_such_setting", "1"),
            ]),
            Act::Scram("secret"),
            Act::Read(Until::Closed),
        ],
    ));
    v.push((
        "startup_unknown_database",
        vec![
            startup(&[("user", "postgres"), ("database", "nope")]),
            Act::Scram("secret"),
            Act::Read(Until::Closed),
        ],
    ));
    // AC-2: version negotiation and refusals.
    v.push((
        "startup_negotiates_3_2",
        vec![
            send(
                "StartupMessage 3.2 user=postgres database=postgres _pq_.something=1",
                startup_bytes(
                    0x0003_0002,
                    &[
                        ("user", "postgres"),
                        ("database", "postgres"),
                        ("_pq_.something", "1"),
                    ],
                ),
            ),
            Act::Scram("secret"),
            ready(1),
        ],
    ));
    v.push((
        "startup_3_2_without_options",
        vec![
            send(
                "StartupMessage 3.2 user=postgres database=postgres",
                startup_bytes(0x0003_0002, &LOGIN),
            ),
            Act::Scram("secret"),
            ready(1),
        ],
    ));
    v.push((
        "startup_3_0_with_an_option",
        vec![
            send(
                "StartupMessage 3.0 user=postgres database=postgres _pq_.x=y",
                startup_bytes(
                    0x0003_0000,
                    &[
                        ("user", "postgres"),
                        ("database", "postgres"),
                        ("_pq_.x", "y"),
                    ],
                ),
            ),
            Act::Scram("secret"),
            ready(1),
        ],
    ));
    v.push((
        "startup_major_2",
        vec![
            send(
                "StartupMessage 2.0 user=postgres",
                startup_bytes(0x0002_0000, &[("user", "postgres")]),
            ),
            Act::Raw,
        ],
    ));
    v.push((
        "startup_major_4",
        vec![
            send(
                "StartupMessage 4.0 user=postgres",
                startup_bytes(0x0004_0000, &[("user", "postgres")]),
            ),
            Act::Read(Until::Closed),
        ],
    ));
    v.push((
        "startup_no_user",
        vec![
            send(
                "StartupMessage 3.0 database=postgres",
                startup_bytes(0x0003_0000, &[("database", "postgres")]),
            ),
            Act::Read(Until::Closed),
        ],
    ));
    v.push((
        "startup_short_length",
        vec![
            send("startup length 7", vec![0, 0, 0, 7, 0, 3, 0]),
            Act::Read(Until::Closed),
        ],
    ));
    v.push((
        "startup_long_length",
        vec![
            send("startup length 10,005", vec![0, 0, 0x27, 0x15, 0, 3, 0, 0]),
            Act::Read(Until::Closed),
        ],
    ));
    // AC-3: SSL and GSS refused, cancel with an unknown key.
    v.push((
        "ssl_then_startup",
        vec![
            send("SSLRequest", vec![0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f]),
            Act::Byte,
            startup(&LOGIN),
            Act::Scram("secret"),
            ready(1),
        ],
    ));
    v.push((
        "ssl_with_data_behind",
        vec![
            send("SSLRequest and StartupMessage in one write", {
                let mut b = vec![0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f];
                b.extend(startup_bytes(0x0003_0000, &LOGIN));
                b
            }),
            Act::Byte,
            Act::Read(Until::Closed),
        ],
    ));
    v.push((
        "gss_then_ssl_then_startup",
        vec![
            send("GSSENCRequest", vec![0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x30]),
            Act::Byte,
            send("SSLRequest", vec![0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f]),
            Act::Byte,
            startup(&LOGIN),
            Act::Scram("secret"),
            ready(1),
        ],
    ));
    v.push((
        "ssl_twice",
        vec![
            send("SSLRequest", vec![0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f]),
            Act::Byte,
            send("SSLRequest", vec![0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f]),
            Act::Read(Until::Closed),
        ],
    ));
    v.push((
        "cancel_unknown_key",
        vec![
            send(
                "CancelRequest pid=1 key=2",
                vec![0, 0, 0, 16, 0x04, 0xd2, 0x16, 0x2e, 0, 0, 0, 1, 0, 0, 0, 2],
            ),
            Act::Read(Until::Closed),
        ],
    ));
    // AC-4: SCRAM failures.
    v.push((
        "auth_wrong_password",
        vec![
            startup(&LOGIN),
            Act::Scram("wrong"),
            Act::Read(Until::Closed),
        ],
    ));
    v.push((
        "auth_unknown_role",
        vec![
            startup(&[("user", "ghost"), ("database", "postgres")]),
            Act::Scram("secret"),
            Act::Read(Until::Closed),
        ],
    ));
    v.push((
        "auth_wrong_message",
        vec![
            startup(&LOGIN),
            Act::Read(Until::Count(1)),
            q("SELECT 1"),
            Act::Read(Until::Closed),
        ],
    ));
    v.push((
        "auth_initial_response_absent",
        vec![
            startup(&LOGIN),
            Act::Read(Until::Count(1)),
            send("SASLInitialResponse SCRAM-SHA-256 length -1", {
                let mut b = cstr("SCRAM-SHA-256");
                b.extend((-1i32).to_be_bytes());
                msg(b'p', &b)
            }),
            Act::Read(Until::Count(1)),
            send("SASLResponse n,,n=,r=abc", msg(b'p', b"n,,n=,r=abc")),
            Act::Read(Until::Count(1)),
        ],
    ));
    for (name, mech, len) in [
        ("auth_unknown_mechanism", "SCRAM-SHA-1", -2),
        ("auth_initial_length_minus_2", "SCRAM-SHA-256", -2),
        ("auth_initial_length_0", "SCRAM-SHA-256", 0_i32),
    ] {
        v.push((
            name,
            vec![
                startup(&LOGIN),
                Act::Read(Until::Count(1)),
                send(&format!("SASLInitialResponse {mech} length {len}"), {
                    let mut b = cstr(mech);
                    b.extend(len.to_be_bytes());
                    msg(b'p', &b)
                }),
                Act::Read(Until::Closed),
            ],
        ));
    }
    // SCRAM messages Postgres refuses, each checked against its words.
    let initial = |data: &[u8]| {
        let mut b = cstr("SCRAM-SHA-256");
        b.extend((data.len() as i32).to_be_bytes());
        b.extend_from_slice(data);
        send(
            &format!("SASLInitialResponse {:?}", String::from_utf8_lossy(data)),
            msg(b'p', &b),
        )
    };
    let firsts: [(&str, &[u8]); 9] = [
        ("scram_first_bad_flag", b"x,,n=,r=abc"),
        ("scram_first_truncated", b"n"),
        ("scram_first_authzid", b"n,a=bob,n=,r=abc"),
        ("scram_first_extension", b"n,,m=ext,n=,r=abc"),
        ("scram_first_empty_nonce", b"n,,n=,r="),
        ("scram_first_nonce_control", b"n,,n=,r=ab\x07c"),
        (
            "scram_first_channel_binding",
            b"p=tls-server-end-point,,n=,r=abc",
        ),
        ("scram_first_no_user", b"n,,r=abc"),
        ("scram_first_nul", b"n,,n=\0,r=abc"),
    ];
    for (name, data) in firsts {
        v.push((
            name,
            vec![
                startup(&LOGIN),
                Act::Read(Until::Count(1)),
                initial(data),
                // An empty nonce is accepted: read the challenge, not a close.
                Act::Read(if data.ends_with(b"r=") {
                    Until::Count(1)
                } else {
                    Until::Closed
                }),
            ],
        ));
    }
    let finals: [(&str, &[u8]); 4] = [
        ("scram_final_garbage", b"garbage"),
        ("scram_final_no_proof", b"c=biws"),
        (
            "scram_final_wrong_nonce",
            b"c=biws,r=wrong,p=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        ),
        ("scram_final_binding_mismatch", b"c=eSws,r=wrong,p=AAAA"),
    ];
    for (name, data) in finals {
        v.push((
            name,
            vec![
                startup(&LOGIN),
                Act::Read(Until::Count(1)),
                initial(b"n,,n=,r=abc"),
                Act::Read(Until::Count(1)),
                send(
                    &format!("SASLResponse {:?}", String::from_utf8_lossy(data)),
                    msg(b'p', data),
                ),
                Act::Read(Until::Closed),
            ],
        ));
    }
    queries::conversations(&mut v);
    queries::non_utf8_startup(&mut v);
    v
}

/// The conversations over the `libpq_pipeline` statements, replayed against
/// the pipeline test engine.
pub fn pipeline_conversations() -> Vec<(&'static str, Vec<Act>)> {
    let mut v = Vec::new();
    pipeline::conversations(&mut v);
    v
}

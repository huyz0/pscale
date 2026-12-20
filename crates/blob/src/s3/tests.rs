use object_store::memory::InMemory;

use super::*;
use crate::{VirtualTime, block_on};

#[test]
fn the_adapter_over_object_stores_memory_store_passes_conformance() {
    let t = StoreTransport::new(Arc::new(InMemory::new()));
    let time = VirtualTime::new();
    for (name, outcome) in block_on(&time, crate::conformance::run(&t, "c")) {
        if name == "cas_missing" {
            // object_store's in-memory store answers 412 where S3 and RustFS answer 404 (the
            // substrate conformance case `cas_missing`); the adapter maps S3's status, so only this stand-in differs.
            assert_eq!(
                outcome,
                Err("If-Match on a missing key: Err(PreconditionFailed)".into())
            );
            continue;
        }
        assert_eq!(outcome, Ok(()), "{name}");
    }
}

#[test]
fn errors_without_a_status_map_by_kind() {
    use object_store::Error as E;
    let src = || -> Box<dyn StdError + Send + Sync> { "x".into() };
    assert_eq!(
        map_error(&E::NotFound {
            path: "p".into(),
            source: src()
        }),
        BlobError::NotFound
    );
    assert_eq!(
        map_error(&E::AlreadyExists {
            path: "p".into(),
            source: src()
        }),
        BlobError::PreconditionFailed
    );
    assert_eq!(
        map_error(&E::Precondition {
            path: "p".into(),
            source: src()
        }),
        BlobError::PreconditionFailed
    );
    assert_eq!(
        map_error(&E::NotModified {
            path: "p".into(),
            source: src()
        }),
        BlobError::PreconditionFailed
    );
    let reset = E::Generic {
        store: "S3",
        source: "connection reset".into(),
    };
    assert!(matches!(map_error(&reset), BlobError::Network(_)));
    let range = E::Generic {
        store: "InMemory",
        source: "Wanted range starting at 9, but object was only 3 bytes long".into(),
    };
    assert_eq!(map_error(&range), BlobError::RangeNotSatisfiable);
    let other = E::NotImplemented {
        operation: "x".into(),
        implementer: "y".into(),
    };
    assert!(matches!(map_error(&other), BlobError::Refused(_)));
}

#[test]
fn a_missing_etag_is_refused() {
    assert!(matches!(etag(None), Err(BlobError::Refused(_))));
    assert_eq!(etag(Some("\"a\"".into())), Ok(ETag::new("\"a\"")));
}

#[test]
fn config_builds_offline_and_never_prints_its_secret() {
    let config = S3Config {
        bucket: "pscale".into(),
        region: "us-east-1".into(),
        endpoint: Some("http://127.0.0.1:9000".into()),
        allow_http: true,
        access_key_id: Some("AKIDEXAMPLE".into()),
        secret_access_key: Some("wJalrXUtnFEMI-secret".into()),
        connect_timeout: Duration::from_secs(1),
    };
    let shown = format!("{config:?}");
    assert!(
        !shown.contains("wJalrXUtnFEMI") && !shown.contains("AKIDEXAMPLE"),
        "{shown}"
    );
    assert!(shown.contains("pscale"));
    assert!(config.connect().is_ok());
    assert!(
        matches!(S3Config::default().connect(), Err(BlobError::Refused(_))),
        "no bucket"
    );
}

#[test]
fn list_and_keys_are_validated() {
    let t = StoreTransport::new(Arc::new(InMemory::new()));
    let time = VirtualTime::new();
    // LIST: test of the adapter's prefix check.
    let bad = block_on(&time, t.list("a/../", None));
    assert!(matches!(bad, Err(BlobError::InvalidKey(_))), "{bad:?}");
}

#[test]
fn statuses_map_to_what_a_retry_can_fix() {
    use super::by_status;
    let cases = [
        (304, "", BlobError::PreconditionFailed),
        (412, "", BlobError::PreconditionFailed),
        (404, "", BlobError::NotFound),
        (409, "", BlobError::Conflict),
        (416, "", BlobError::RangeNotSatisfiable),
        (429, "", BlobError::SlowDown),
        (503, "SlowDown", BlobError::SlowDown),
        (400, "<Code>RequestTimeout</Code>", BlobError::Timeout),
        (500, "", BlobError::Server(500)),
        (502, "", BlobError::Server(502)),
    ];
    for (code, text, want) in cases {
        assert_eq!(by_status(code, text), want, "{code}");
    }
    assert!(matches!(
        by_status(400, "InvalidArgument"),
        BlobError::Refused(_)
    ));
    assert!(matches!(
        by_status(403, "AccessDenied"),
        BlobError::Refused(_)
    ));
}

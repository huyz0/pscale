use object_store::memory::InMemory;

use std::time::Duration;

use super::*;
use crate::{GcsConfig, S3Config, VirtualTime, block_on};

#[test]
fn the_adapter_over_object_stores_memory_store_passes_conformance() {
    let t = StoreTransport::new(Arc::new(InMemory::new()));
    let time = VirtualTime::new();
    for (name, outcome) in block_on(&time, crate::conformance::run(&t, "c")) {
        assert_eq!(outcome, Ok(()), "{name}");
    }
}

#[test]
fn a_cas_on_a_missing_object_is_412_whatever_the_backend_answers() {
    // S3 answers 404, GCS 412: both are the contract's 412 for a compare-and-swap.
    assert_eq!(
        put_error(BlobError::NotFound, true),
        BlobError::PreconditionFailed
    );
    assert_eq!(
        put_error(BlobError::PreconditionFailed, true),
        BlobError::PreconditionFailed
    );
    // An overwrite or a create keeps the status it got.
    assert_eq!(put_error(BlobError::NotFound, false), BlobError::NotFound);
    assert_eq!(put_error(BlobError::Timeout, true), BlobError::Timeout);
}

#[test]
fn versions_are_etags_or_generations_as_the_backend_names_them() {
    let s3 = StoreTransport::new(Arc::new(InMemory::new()));
    let gcs = StoreTransport::with_versioning(Arc::new(InMemory::new()), Versioning::Generation);
    let tag = || Some("\"etag\"".to_owned());
    let generation = || Some("1700000000000001".to_owned());
    assert_eq!(
        s3.version(tag(), generation()),
        Ok(Version::new("\"etag\""))
    );
    assert_eq!(
        gcs.version(tag(), generation()),
        Ok(Version::new("1700000000000001"))
    );
    assert!(matches!(
        gcs.version(tag(), None),
        Err(BlobError::Refused(_))
    ));
    assert!(matches!(
        s3.version(None, generation()),
        Err(BlobError::Refused(_))
    ));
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
        (408, "", BlobError::Timeout),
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

#[test]
fn gcs_config_builds_offline_and_never_prints_its_key() {
    let config = GcsConfig {
        bucket: "pscale".into(),
        base_url: Some("http://127.0.0.1:4443".into()),
        service_account_key: Some("{\"private_key\": \"-----BEGIN secret\"}".into()),
        anonymous: true,
        connect_timeout: Duration::from_secs(1),
    };
    let shown = format!("{config:?}");
    assert!(!shown.contains("secret"), "{shown}");
    assert!(shown.contains("pscale") && shown.contains("<redacted>"));
    let anonymous = GcsConfig {
        service_account_key: None,
        ..config
    };
    assert!(anonymous.connect().is_ok());
    assert!(
        matches!(GcsConfig::default().connect(), Err(BlobError::Refused(_))),
        "no bucket"
    );
}

#[test]
fn an_http_endpoint_is_allowed_through_to_the_client() {
    // `with_client_options` replaces options set before it: a lost `allow_http` makes every
    // request fail to build ("builder error") before it is sent. Port 1 refuses instead.
    let s3 = S3Config {
        bucket: "b".into(),
        region: "us-east-1".into(),
        endpoint: Some("http://127.0.0.1:1".into()),
        allow_http: true,
        access_key_id: Some("k".into()),
        secret_access_key: Some("s".into()),
        connect_timeout: Duration::from_secs(1),
    };
    let gcs = GcsConfig {
        bucket: "b".into(),
        base_url: Some("http://127.0.0.1:1".into()),
        anonymous: true,
        connect_timeout: Duration::from_secs(1),
        ..GcsConfig::default()
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for t in [s3.connect().unwrap(), gcs.connect().unwrap()] {
        let k = ObjectKey::new("c/x").unwrap();
        let out = rt.block_on(t.put(&k, Bytes::from_static(b"x"), PutCondition::None));
        let shown = format!("{out:?}");
        assert!(out.is_err() && !shown.contains("builder error"), "{shown}");
    }
}

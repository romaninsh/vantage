//! Tests that need no store: url forms, key checks, the listing parser
//! and what `Debug` and errors leave out.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use vantage_object_store::__test_support::{bucket_of, parse_list, token_source};
use vantage_object_store::{Auth, ObjectStore, StoreConfig, check_key};

/// A one-route HTTP server: answers every request with `body` and keeps
/// count of the requests and the last one's text.
struct Stub {
    url: String,
    hits: Arc<AtomicUsize>,
    last: Arc<Mutex<String>>,
}

async fn stub(body: &'static str) -> Stub {
    scripted_stub(vec![Some(body)]).await
}

/// Answers the n-th request with `replies[n]`, the last reply repeating.
/// `None` reads the request and closes the connection unanswered: the
/// client connected, then the call failed.
async fn scripted_stub(replies: Vec<Option<&'static str>>) -> Stub {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/token", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let last = Arc::new(Mutex::new(String::new()));
    let (h, l) = (hits.clone(), last.clone());
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let mut req = Vec::new();
            let mut buf = [0u8; 4096];
            // Headers, then as much body as Content-Length says.
            loop {
                let n = sock.read(&mut buf).await.unwrap_or(0);
                req.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&req).to_string();
                if let Some(end) = text.find("\r\n\r\n") {
                    let len = text[..end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if req.len() >= end + 4 + len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let n = h.fetch_add(1, Ordering::SeqCst);
            *l.lock().unwrap() = String::from_utf8_lossy(&req).to_string();
            let Some(body) = replies[n.min(replies.len() - 1)] else {
                drop(sock);
                continue;
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });
    Stub { url, hits, last }
}

/// An address where nothing listens: connecting is refused at once.
async fn refused_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    format!("http://{addr}/token")
}

fn adc_file(name: &str, json: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "vantage-object-store-{name}-{}.json",
        std::process::id()
    ));
    std::fs::write(&path, json).unwrap();
    path
}

#[tokio::test]
async fn metadata_token_is_parsed_and_cached() {
    let meta = stub(r#"{"access_token":"tok-meta","expires_in":3599,"token_type":"Bearer"}"#).await;
    let source = token_source(Some(meta.url.clone()), None, refused_url().await);
    assert_eq!(source.token().await.unwrap(), "tok-meta");
    assert_eq!(source.token().await.unwrap(), "tok-meta");
    assert_eq!(meta.hits.load(Ordering::SeqCst), 1, "second call is cached");
    let req = meta.last.lock().unwrap().to_ascii_lowercase();
    assert!(req.contains("metadata-flavor: google"), "{req}");
}

#[tokio::test]
async fn token_near_expiry_is_fetched_again() {
    // 30 s left is inside the 60 s margin: every call fetches.
    let meta = stub(r#"{"access_token":"tok-short","expires_in":30,"token_type":"Bearer"}"#).await;
    let source = token_source(Some(meta.url.clone()), None, refused_url().await);
    source.token().await.unwrap();
    source.token().await.unwrap();
    assert_eq!(meta.hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn adc_authorized_user_is_exchanged() {
    let exchange =
        stub(r#"{"access_token":"tok-user","expires_in":3599,"token_type":"Bearer"}"#).await;
    let adc = adc_file(
        "user",
        r#"{"type":"authorized_user","client_id":"cid.apps","client_secret":"csecret","refresh_token":"1//rtok"}"#,
    );
    // No metadata server: the ADC file is next.
    let source = token_source(
        Some(refused_url().await),
        Some(adc.clone()),
        exchange.url.clone(),
    );
    assert_eq!(source.token().await.unwrap(), "tok-user");
    assert_eq!(source.token().await.unwrap(), "tok-user");
    assert_eq!(exchange.hits.load(Ordering::SeqCst), 1);
    let req = exchange.last.lock().unwrap().clone();
    assert!(req.starts_with("POST "), "token exchange is a POST");
    assert!(req.contains("grant_type=refresh_token"));
    assert!(req.contains("client_id=cid.apps"));
    assert!(req.contains("refresh_token=1%2F%2Frtok"));
    std::fs::remove_file(adc).unwrap();
}

#[tokio::test]
async fn service_account_file_is_refused() {
    let adc = adc_file(
        "sa",
        r#"{"type":"service_account","client_email":"x@y.iam.gserviceaccount.com","private_key":"-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n"}"#,
    );
    let source = token_source(
        Some(refused_url().await),
        Some(adc.clone()),
        refused_url().await,
    );
    let err = source.token().await.unwrap_err();
    assert!(
        format!("{err}").contains("a service-account key file is not supported"),
        "{err}"
    );
    assert!(!format!("{err:?}").contains("PRIVATE KEY"));
    std::fs::remove_file(adc).unwrap();
}

/// A path where no ADC file is, as on Cloud Run.
fn missing_adc() -> Option<PathBuf> {
    Some(std::env::temp_dir().join("vantage-object-store-no-such-adc.json"))
}

const SHORT_TOKEN: &str = r#"{"access_token":"tok-meta","expires_in":30,"token_type":"Bearer"}"#;

#[tokio::test]
async fn metadata_survives_a_failed_call() {
    // A token, then a call that fails after connecting, then a token.
    // Every token is near expiry, so each call goes to the server.
    let meta = scripted_stub(vec![Some(SHORT_TOKEN), None, Some(SHORT_TOKEN)]).await;
    let source = token_source(Some(meta.url.clone()), missing_adc(), refused_url().await);
    assert_eq!(source.token().await.unwrap(), "tok-meta");
    let err = source.token().await.unwrap_err();
    let shown = format!("{err}");
    assert!(shown.contains("metadata"), "{shown}");
    assert!(!shown.contains("gcloud auth"), "wrong fix offered: {shown}");
    assert_eq!(source.token().await.unwrap(), "tok-meta");
    assert_eq!(meta.hits.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn metadata_failing_after_connect_on_first_call_is_asked_again() {
    let meta = scripted_stub(vec![None, Some(SHORT_TOKEN)]).await;
    let source = token_source(Some(meta.url.clone()), missing_adc(), refused_url().await);
    let err = source.token().await.unwrap_err();
    assert!(format!("{err}").contains("metadata"), "{err}");
    assert_eq!(source.token().await.unwrap(), "tok-meta");
    assert_eq!(meta.hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn no_source_names_the_metadata_cause() {
    let source = token_source(
        Some(refused_url().await),
        missing_adc(),
        refused_url().await,
    );
    let err = source.token().await.unwrap_err();
    let shown = format!("{err}");
    assert!(shown.contains("metadata_server"), "{shown}");
    assert!(
        shown.contains("gcloud auth application-default login"),
        "{shown}"
    );
}

#[test]
fn identity_refuses_plain_http() {
    let plain = ObjectStore::new(StoreConfig {
        url: "http://storage.googleapis.com/b".into(),
        auth: Auth::Identity,
        region: "auto".into(),
    });
    assert!(
        plain.is_err(),
        "a bearer token must not go out in cleartext"
    );
}

const SECRET: &str = "s3cr3t-never-shown-0123456789";

fn keys() -> Auth {
    Auth::Keys {
        access_key: "AKIDLOCAL".into(),
        secret_key: SECRET.into(),
    }
}

/// The url a presigned PUT to `key` gets, up to its query: the host in
/// it is the host signed.
async fn presigned_base(url: &str, key: &str) -> String {
    let store = ObjectStore::new(StoreConfig {
        url: url.into(),
        auth: keys(),
        region: "us-east-1".into(),
    })
    .unwrap();
    let link = store
        .presign_put(key, "image/jpeg", 1, Duration::from_secs(60), None)
        .await
        .unwrap();
    link.url.split('?').next().unwrap().to_string()
}

#[tokio::test]
async fn url_forms() {
    // A default port is dropped, so the signed host is what is sent.
    assert_eq!(
        presigned_base("https://h:443/b", "a.jpg").await,
        "https://h/b/a.jpg"
    );
    assert_eq!(
        presigned_base("http://H:80/b/", "a.jpg").await,
        "http://h/b/a.jpg"
    );
    assert_eq!(
        presigned_base("http://localhost:9000/b", "a.jpg").await,
        "http://localhost:9000/b/a.jpg"
    );
    // Each key segment is percent-encoded; the slashes between them stay.
    assert_eq!(
        presigned_base("https://h/b", "a b/c+d/é.jpg").await,
        "https://h/b/a%20b/c%2Bd/%C3%A9.jpg"
    );
    for bad in [
        "https://u:p@h/b",
        "https://h/b?x=1",
        "https://h/b#f",
        // The parser reads `b` as the host, so this names no bucket.
        "https:///b",
        "ftp://h/b",
        "https://h/b/c",
    ] {
        assert!(bucket_of(bad).is_err(), "{bad} should be refused");
    }
    assert_eq!(
        bucket_of("https://storage.googleapis.com/b").unwrap(),
        ("b".to_string(), true)
    );
    assert_eq!(
        bucket_of("http://localhost:9000/b").unwrap(),
        ("b".to_string(), true)
    );
    assert_eq!(
        bucket_of("https://b.s3.eu-west-2.amazonaws.com").unwrap(),
        ("b".to_string(), false)
    );
    assert!(bucket_of("http://localhost:9000").is_err());
    assert!(bucket_of("https://storage.googleapis.com/").is_err());
}

#[test]
fn refused_url_error_hides_userinfo() {
    for url in ["https://user:s3cret@h/b", "https://user:s3cret@h/b/c?x"] {
        let err = bucket_of(url).unwrap_err();
        let shown = format!("{err} {err:?}");
        assert!(!shown.contains("s3cret"), "{shown}");
    }
    let err = bucket_of("https://h/b/c").unwrap_err();
    assert!(format!("{err:?}").contains("https://h/b/c"), "{err:?}");
}

#[test]
fn check_key_refuses() {
    for bad in ["", "/a", "a/../b", "a//b", "a\0b", "a\nb"] {
        assert!(check_key(bad).is_err(), "{bad:?} should be refused");
    }
    check_key("a/b.jpg").unwrap();
}

#[test]
fn listing_parser() {
    let page = parse_list(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
  <Name>b</Name><Prefix>icons/</Prefix><KeyCount>2</KeyCount><MaxKeys>2</MaxKeys>
  <IsTruncated>true</IsTruncated>
  <Contents>
    <Key>icons/a &amp; b.jpg</Key>
    <LastModified>2026-12-12T10:00:00.000Z</LastModified>
    <ETag>&quot;9b2cf535f27731c974343645a3985328&quot;</ETag>
    <Size>1024</Size><StorageClass>STANDARD</StorageClass>
  </Contents>
  <Contents>
    <Key>icons/c.jpg</Key>
    <LastModified>2026-12-12T10:00:01.500Z</LastModified>
    <ETag>"d41d8cd98f00b204e9800998ecf8427e"</ETag>
    <Size>0</Size><StorageClass>STANDARD</StorageClass>
  </Contents>
  <NextContinuationToken>1ueGcxLPRx1Tr/XYExHnhbYLgveDs2J/wm36Hy4vbOwM=</NextContinuationToken>
</ListBucketResult>"#,
    )
    .unwrap();
    assert_eq!(page.objects.len(), 2);
    assert_eq!(page.objects[0].key, "icons/a & b.jpg");
    assert_eq!(page.objects[0].size, 1024);
    assert_eq!(page.objects[0].etag, "9b2cf535f27731c974343645a3985328");
    assert_eq!(page.objects[0].content_type, None);
    assert_eq!(
        page.objects[1].modified.to_rfc3339(),
        "2026-12-12T10:00:01.500+00:00"
    );
    assert_eq!(
        page.next.as_deref(),
        Some("1ueGcxLPRx1Tr/XYExHnhbYLgveDs2J/wm36Hy4vbOwM=")
    );

    let last = parse_list(
        "<ListBucketResult><IsTruncated>false</IsTruncated>\
         <Contents><Key>x</Key><LastModified>2026-12-12T10:00:00Z</LastModified>\
         <ETag>\"e\"</ETag><Size>1</Size></Contents></ListBucketResult>",
    )
    .unwrap();
    assert_eq!(last.objects.len(), 1);
    assert_eq!(last.next, None);
}

#[test]
fn identity_needs_gcs_and_no_keys() {
    let minio = ObjectStore::new(StoreConfig {
        url: "http://localhost:9000/b".into(),
        auth: Auth::Identity,
        region: "auto".into(),
    });
    assert!(minio.is_err());

    ObjectStore::new(StoreConfig {
        url: "https://storage.googleapis.com/b".into(),
        auth: Auth::Identity,
        region: "auto".into(),
    })
    .unwrap();
}

/// A bearer token goes only to GCS's own hosts, as reqwest will parse them.
#[test]
fn identity_refuses_a_lookalike_host() {
    let identity = |url: &str| {
        ObjectStore::new(StoreConfig {
            url: url.into(),
            auth: Auth::Identity,
            region: "auto".into(),
        })
    };
    for lookalike in [
        r"https://evil.com\.storage.googleapis.com/b",
        "https://evil.com%2F.storage.googleapis.com/b",
        "https://storage.googleapis.com.evil.com/b",
        "https://x@storage.googleapis.com/b",
        "https://other.storage.googleapis.com/b",
        "https://storage.googleapis.com:8443/b",
    ] {
        assert!(
            identity(lookalike).is_err(),
            "{lookalike} should be refused"
        );
    }
    identity("https://storage.googleapis.com:443/b").unwrap();
    identity("https://b.storage.googleapis.com").unwrap();
}

#[tokio::test]
async fn debug_hides_secrets() {
    // Nothing listens on port 9: every request fails to connect.
    let store = ObjectStore::new(StoreConfig {
        url: "http://127.0.0.1:9/b".into(),
        auth: keys(),
        region: "us-east-1".into(),
    })
    .unwrap();
    let shown = format!("{store:?}");
    assert!(!shown.contains(SECRET), "{shown}");

    let link = store
        .presign_put("a/b.jpg", "image/jpeg", 10, Duration::from_secs(600), None)
        .await
        .unwrap();
    let signature = link
        .url
        .split("X-Amz-Signature=")
        .nth(1)
        .expect("link is signed")
        .to_string();
    let shown = format!("{link:?}");
    assert!(!shown.contains(&signature), "{shown}");
    assert!(!shown.contains(SECRET), "{shown}");

    let err = store.head("a/b.jpg").await.unwrap_err();
    for shown in [format!("{err}"), format!("{err:?}")] {
        assert!(!shown.contains(SECRET), "{shown}");
        assert!(!shown.contains(&signature), "{shown}");
        assert!(!shown.contains("Signature="), "{shown}");
    }
}

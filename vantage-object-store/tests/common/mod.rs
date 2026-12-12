//! The live cases every store runs (`minio.rs`, `gcs.rs`). Each test
//! binary passes its own store; what differs per store is a parameter.

#![allow(dead_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::io::Cursor;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncRead, ReadBuf};
use vantage_object_store::{ObjectStore, PutOptions};

/// Counts live heap bytes per thread so `put_streams` can see its peak.
/// Each `#[tokio::test]` runs a single-threaded runtime, so the upload
/// and its connection tasks allocate on the test's own thread, and tests
/// running in parallel don't show up in its count.
struct CountingAlloc;

thread_local! {
    static CURRENT: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

fn track(delta: isize) {
    // `try_with`: the thread-locals may already be gone at thread exit.
    let _ = CURRENT.try_with(|c| {
        let now = c.get() + delta;
        c.set(now);
        let _ = PEAK.try_with(|p| p.set(p.get().max(now)));
    });
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            track(layout.size() as isize);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        track(-(layout.size() as isize));
    }
}

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

/// A prefix no other run shares.
pub fn prefix(test: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("live/{test}/{nanos}/")
}

pub fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

pub fn opts(content_type: &str, cache_control: Option<&str>) -> PutOptions {
    PutOptions {
        content_type: content_type.into(),
        cache_control: cache_control.map(str::to_string),
    }
}

/// A key as a url path, the way the crate sends it.
pub fn encode(key: &str) -> String {
    key.split('/')
        .map(|seg| {
            seg.bytes()
                .map(|b| {
                    if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                        (b as char).to_string()
                    } else {
                        format!("%{b:02X}")
                    }
                })
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("/")
}

pub async fn put_head_get_delete(store: &ObjectStore) {
    // A space and a `+` must reach the store as part of the key.
    let key = format!("{}a b+c.png", prefix("put_head_get_delete"));
    let data = pattern(1024 * 1024);

    let put = store
        .put_from(
            &key,
            Cursor::new(data.clone()),
            data.len() as u64,
            opts("image/png", Some("public, max-age=60")),
        )
        .await
        .unwrap();
    assert_eq!(put.key, key);

    let head = store.head(&key).await.unwrap().expect("object exists");
    assert_eq!(head.size, data.len() as u64);
    assert_eq!(head.content_type.as_deref(), Some("image/png"));
    assert!(!head.etag.is_empty());
    assert_eq!(head.etag, put.etag);

    let listed = store.list(&key, None, 10).await.unwrap();
    assert_eq!(listed.objects.len(), 1);
    assert_eq!(listed.objects[0].key, key);

    let mut out = Vec::new();
    let got = store.get_to(&key, &mut out).await.unwrap();
    assert_eq!(got.size, data.len() as u64);
    assert!(out == data, "downloaded bytes differ");

    store.delete(&key).await.unwrap();
    assert!(store.head(&key).await.unwrap().is_none());
    store.delete(&key).await.unwrap();
    assert!(
        store
            .get_to(&key, &mut Vec::new())
            .await
            .unwrap_err()
            .is_not_found()
    );
}

pub async fn list_pages_in_key_order(store: &ObjectStore) {
    let prefix = prefix("list_pages_in_key_order");
    // Put out of order; the listing must come back sorted.
    for name in ["d", "a", "e", "c", "b"] {
        store
            .put_from(
                &format!("{prefix}{name}.txt"),
                Cursor::new(name.as_bytes().to_vec()),
                1,
                opts("text/plain", None),
            )
            .await
            .unwrap();
    }

    let mut keys = Vec::new();
    let mut sizes = Vec::new();
    let mut after: Option<String> = None;
    for _ in 0..3 {
        let page = store.list(&prefix, after.as_deref(), 2).await.unwrap();
        sizes.push(page.objects.len());
        keys.extend(page.objects.into_iter().map(|o| o.key));
        after = page.next;
    }
    assert_eq!(sizes, [2, 2, 1]);
    assert_eq!(after, None, "three pages hold all five");
    let expected: Vec<String> = ["a", "b", "c", "d", "e"]
        .iter()
        .map(|n| format!("{prefix}{n}.txt"))
        .collect();
    assert_eq!(keys, expected);

    for key in keys {
        store.delete(&key).await.unwrap();
    }
}

/// `fetch` reads an object outside the client and returns its
/// `Cache-Control` and bytes: `ObjectMeta` carries no Cache-Control.
pub async fn copy_then_delete_source(
    store: &ObjectStore,
    fetch: impl AsyncFn(&str) -> (String, Vec<u8>),
) {
    let prefix = prefix("copy_then_delete_source");
    let from = format!("{prefix}uploads/x y.jpg");
    let to = format!("{prefix}icons/x y.jpg");
    let data = pattern(4096);
    store
        .put_from(
            &from,
            Cursor::new(data.clone()),
            4096,
            opts("image/jpeg", None),
        )
        .await
        .unwrap();

    let immutable = "public, max-age=31536000, immutable";
    let copied = store.copy(&from, &to, Some(immutable)).await.unwrap();
    assert_eq!(copied.key, to);
    assert_eq!(copied.size, 4096);
    assert_eq!(copied.content_type.as_deref(), Some("image/jpeg"));

    store.delete(&from).await.unwrap();
    assert!(store.head(&from).await.unwrap().is_none());

    let (cache_control, bytes) = fetch(&to).await;
    assert_eq!(cache_control, immutable);
    assert!(bytes == data, "copied bytes differ");

    store.delete(&to).await.unwrap();
}

/// Yields `left` bytes, at most `chunk` per read, without holding them.
struct ChunkReader {
    left: usize,
    chunk: usize,
}

impl AsyncRead for ChunkReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let n = self.left.min(self.chunk).min(buf.remaining());
        let fill = [7u8; 4096];
        let mut written = 0;
        while written < n {
            let m = (n - written).min(fill.len());
            buf.put_slice(&fill[..m]);
            written += m;
        }
        self.left -= n;
        Poll::Ready(Ok(()))
    }
}

/// Puts `total` bytes from a reader yielding 64 KiB at a time and checks
/// the heap never held anything near `total`.
pub async fn put_streams(store: &ObjectStore, total: usize) {
    let key = format!("{}big.bin", prefix("put_streams"));

    let baseline = CURRENT.with(Cell::get);
    PEAK.with(|p| p.set(baseline));
    let meta = store
        .put_from(
            &key,
            ChunkReader {
                left: total,
                chunk: 64 * 1024,
            },
            total as u64,
            opts("application/octet-stream", None),
        )
        .await
        .unwrap();
    let peak = (PEAK.with(Cell::get) - baseline).max(0) as usize;

    assert_eq!(meta.size, total as u64);
    // A buffered body alone would be `total`.
    assert!(
        peak < total / 4,
        "peak heap during the upload was {} KB",
        peak / 1024
    );
    store.delete(&key).await.unwrap();
}

/// A file that grew between stat and upload must not be stored cut short.
pub async fn put_rejects_a_longer_reader(store: &ObjectStore) {
    let key = format!("{}grew.bin", prefix("put_rejects_a_longer_reader"));
    let size = 200 * 1024;
    let err = store
        .put_from(
            &key,
            Cursor::new(pattern(size + 1)),
            size as u64,
            opts("application/octet-stream", None),
        )
        .await
        .unwrap_err();
    assert!(
        format!("{err}").contains("more bytes than the declared size"),
        "{err}"
    );
    assert!(err.is_invalid_value(), "{err}");
    assert!(store.head(&key).await.unwrap().is_none());
}

pub async fn put_rejects_a_shorter_reader(store: &ObjectStore) {
    let key = format!("{}shrank.bin", prefix("put_rejects_a_shorter_reader"));
    let size = 200 * 1024;
    let err = store
        .put_from(
            &key,
            Cursor::new(pattern(size - 1)),
            size as u64,
            opts("application/octet-stream", None),
        )
        .await
        .unwrap_err();
    assert!(
        format!("{err}").contains("short of the declared size"),
        "{err}"
    );
    assert!(err.is_invalid_value(), "{err}");
    assert!(store.head(&key).await.unwrap().is_none());
}

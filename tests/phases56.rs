use std::fs;

use updraft::{remote, store::Store};

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("updraft-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn cache_index(hash: &str) -> String {
    format!(r#"{{"artifacts":[{{"name":"libx.rlib","hash":"{hash}"}}]}}"#)
}

#[test]
fn gc_keeps_referenced_blobs_and_removes_orphans() {
    let dir = temp_dir("gc");
    let store = Store::with_root(dir.join("home")).unwrap();
    let hash = store.put_bytes(b"artifact").unwrap();

    let cache = store.cache_dir("fingerprint");
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("index.json"), cache_index(&hash.0)).unwrap();

    let report = store.gc().unwrap();
    assert_eq!(report.blobs_removed, 0);
    assert!(store.blob_path(&hash).is_file());

    fs::remove_dir_all(&cache).unwrap();
    let report = store.gc().unwrap();
    assert_eq!(report.blobs_removed, 1);
    assert!(report.bytes_reclaimed >= 8);
    assert!(!store.blob_path(&hash).is_file());

    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn remote_cache_pushes_and_pulls_artifacts() {
    let dir = temp_dir("remote");
    let store = Store::with_root(dir.join("home")).unwrap();
    let remote = dir.join("remote-shared");
    let cache = store.cache_dir("fingerprint");
    let hash = store.put_bytes(b"artifact").unwrap();

    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("index.json"), cache_index(&hash.0)).unwrap();

    remote::push_to(&remote, &store, "fingerprint", &cache).unwrap();
    assert!(remote.join("blobs").join(&hash.0).is_file());

    fs::remove_file(store.blob_path(&hash)).unwrap();
    fs::remove_dir_all(&cache).unwrap();

    assert!(remote::pull_from(&remote, &store, "fingerprint", &cache).unwrap());
    assert!(store.blob_path(&hash).is_file());
    assert!(cache.join("index.json").is_file());

    fs::remove_dir_all(&dir).unwrap();
}

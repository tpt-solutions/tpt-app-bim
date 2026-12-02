// SPDX-License-Identifier: MIT OR Apache-2.0
//! Blob storage in a directory on this machine (`TPT_BLOB_DIR`). Used for running the whole app
//! on one desktop, instead of S3. Not shared between replicas.
//!
//! Keys are the server's own paths, such as `projects/<uuid>/models/<uuid>.ifc`. Each key becomes
//! a file under the root. A key that could leave the root is refused.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use tpt_app_bim_api::store::{BlobError, BlobStore};

use crate::sweep::BlobDelete;

pub struct DirBlobs {
    root: PathBuf,
}

impl DirBlobs {
    /// Use `root` as the store, creating it if needed.
    pub fn new(root: PathBuf) -> Result<Self, std::io::Error> {
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    /// The file for a key. Refuses any key that is not a plain relative path.
    fn path_for(&self, key: &str) -> Result<PathBuf, BlobError> {
        let plain = !key.is_empty()
            && !key.starts_with('/')
            && !key.contains('\\')
            && !key.contains(':')
            && key
                .split('/')
                .all(|part| !part.is_empty() && part != "." && part != "..");
        if !plain {
            return Err(BlobError(format!("invalid blob key: {key}")));
        }
        let mut path = self.root.clone();
        for part in key.split('/') {
            path.push(part);
        }
        Ok(path)
    }
}

/// A name for a temporary file next to `target`, unique enough for one machine.
fn temp_name(target: &Path) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.{nanos}.tmp", std::process::id()));
    target.with_file_name(name)
}

impl BlobStore for DirBlobs {
    async fn put(&self, key: &str, body: Bytes) -> Result<(), BlobError> {
        let path = self.path_for(key)?;
        // Write to a temporary file and rename it, so a reader never sees a partial file.
        // Blocking file I/O runs on a blocking thread.
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let parent = path.parent().ok_or("blob path has no parent")?;
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            let tmp = temp_name(&path);
            fs::write(&tmp, &body).map_err(|e| e.to_string())?;
            fs::rename(&tmp, &path).map_err(|e| {
                let _ = fs::remove_file(&tmp);
                e.to_string()
            })
        })
        .await
        .map_err(|e| BlobError(e.to_string()))?
        .map_err(BlobError)
    }

    async fn get(&self, key: &str) -> Result<Bytes, BlobError> {
        let path = self.path_for(key)?;
        tokio::task::spawn_blocking(move || fs::read(&path))
            .await
            .map_err(|e| BlobError(e.to_string()))?
            .map(Bytes::from)
            .map_err(|e| BlobError(e.to_string()))
    }

    async fn delete(&self, key: &str) -> Result<(), BlobError> {
        self.delete_blob(key).await.map(|_| ()).map_err(BlobError)
    }
}

impl BlobDelete for DirBlobs {
    /// Ok(false) if the file was already gone.
    async fn delete_blob(&self, key: &str) -> Result<bool, String> {
        let path = self.path_for(key).map_err(|e| e.0)?;
        tokio::task::spawn_blocking(move || match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.to_string()),
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh directory under the system temp dir, unique per test.
    fn scratch(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("tpt-blobs-{name}-{}-{nanos}", std::process::id()))
    }

    #[tokio::test]
    async fn put_get_delete_round_trip() {
        let root = scratch("roundtrip");
        let store = DirBlobs::new(root.clone()).unwrap();
        let key = "projects/p1/models/m1.ifc";
        store
            .put(key, Bytes::from_static(b"ISO-10303"))
            .await
            .unwrap();
        assert_eq!(
            store.get(key).await.unwrap(),
            Bytes::from_static(b"ISO-10303")
        );
        assert!(root.join("projects/p1/models/m1.ifc").is_file());
        // No temporary file is left behind.
        let leftovers: Vec<_> = fs::read_dir(root.join("projects/p1/models"))
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());

        assert!(store.delete_blob(key).await.unwrap());
        assert!(
            !store.delete_blob(key).await.unwrap(),
            "second delete is a no-op"
        );
        assert!(store.get(key).await.is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn keys_cannot_leave_the_root() {
        let root = scratch("traversal");
        let store = DirBlobs::new(root.clone()).unwrap();
        for bad in [
            "../escape",
            "a/../../escape",
            "/abs",
            "a\\b",
            "C:x",
            "",
            "a//b",
            "a/./b",
        ] {
            assert!(
                store.put(bad, Bytes::from_static(b"x")).await.is_err(),
                "accepted key {bad:?}"
            );
            assert!(store.get(bad).await.is_err(), "get accepted {bad:?}");
        }
        let _ = fs::remove_dir_all(root);
    }
}

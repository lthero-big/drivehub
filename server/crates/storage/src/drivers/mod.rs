//! Native cloud-drive drivers (DEPTAI-481 / RHEA-777), referencing OpenList (AGPL-3.0, see NOTICE).
pub mod onedrive;
pub mod p115;
pub mod pikpak;

use crate::{ByteStream, Result, StorageError};
use bytes::Bytes;
use futures::StreamExt;
use std::path::PathBuf;

/// Streamed uploads up to this size stay in memory (`Src::Mem`) instead of creating a
/// spool file on disk (4 MiB also matches OneDrive's single-PUT threshold).
const MEM_SPOOL_LIMIT: usize = 4 << 20;

/// Upload source: small payloads stay in memory, larger streamed uploads spill to a temp file.
pub(crate) enum Src {
    Mem(Bytes),
    File(PathBuf, u64),
}

fn non_empty_env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn spool_candidate_dirs(extra: Option<PathBuf>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !p.as_os_str().is_empty() && !dirs.contains(&p) {
            dirs.push(p);
        }
    };
    if let Some(p) = extra {
        push_unique(p);
    }
    if let Some(p) = non_empty_env_path("DRIVEHUB_SPOOL_DIR") {
        push_unique(p);
    }
    push_unique(std::env::temp_dir());
    if let Some(data_dir) = non_empty_env_path("DRIVEHUB_DATA_DIR") {
        push_unique(data_dir.join("tmp"));
    }
    #[cfg(unix)]
    push_unique(PathBuf::from("/tmp"));
    dirs
}

fn create_spool_file_in(
    candidates: &[PathBuf],
    tag: &str,
) -> std::result::Result<(PathBuf, std::fs::File), StorageError> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut last_err: Option<(PathBuf, std::io::Error)> = None;
    for dir in candidates {
        if let Err(e) = std::fs::create_dir_all(dir) {
            last_err = Some((dir.clone(), e));
            continue;
        }
        let path = dir.join(format!(
            "drivehub-{tag}-{}-{}.part",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        match std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .read(true)
            .open(&path)
        {
            Ok(f) => return Ok((path, f)),
            Err(e) => last_err = Some((path, e)),
        }
    }
    match last_err {
        Some((p, e)) => Err(StorageError::Backend(format!(
            "spool ({}): {e}",
            p.display()
        ))),
        None => Err(StorageError::Backend(
            "spool: no writable temporary directory available".into(),
        )),
    }
}

impl Src {
    /// Buffers small streams in memory and spills larger streams to a temp file
    /// (removed on drop) so huge uploads never sit in RAM.
    pub(crate) async fn spool(data: &mut ByteStream, tag: &str) -> Result<Src> {
        let candidates = spool_candidate_dirs(None);
        Self::spool_with(data, tag, MEM_SPOOL_LIMIT, candidates).await
    }

    async fn spool_with(
        data: &mut ByteStream,
        tag: &str,
        mem_limit: usize,
        candidates: Vec<PathBuf>,
    ) -> Result<Src> {
        let io = |e: std::io::Error| StorageError::Backend(format!("spool: {e}"));
        let mut mem = Vec::new();
        let mut file_state: Option<(std::sync::Arc<std::fs::File>, Src)> = None;
        let mut n = 0u64;

        while let Some(c) = data.next().await {
            let c = c.map_err(io)?;
            if c.is_empty() {
                continue;
            }
            if file_state.is_none() && mem.len().saturating_add(c.len()) <= mem_limit {
                mem.extend_from_slice(&c);
                n += c.len() as u64;
                continue;
            }

            if file_state.is_none() {
                let prefix = std::mem::take(&mut mem);
                let tag_owned = tag.to_string();
                let dirs = candidates.clone();
                let (path, f) = tokio::task::spawn_blocking(move || {
                    use std::io::Write;
                    let (path, mut f) = create_spool_file_in(&dirs, &tag_owned)?;
                    if !prefix.is_empty() {
                        if let Err(e) = f.write_all(&prefix) {
                            let _ = std::fs::remove_file(&path);
                            return Err(StorageError::Backend(format!(
                                "spool ({}): {e}",
                                path.display()
                            )));
                        }
                    }
                    Ok::<_, StorageError>((path, f))
                })
                .await
                .map_err(|e| StorageError::Backend(format!("spool: {e}")))??;
                file_state = Some((std::sync::Arc::new(f), Src::File(path, n)));
            }

            let (f, src) = file_state.as_mut().unwrap();
            n += c.len() as u64;
            let f_clone = f.clone();
            tokio::task::spawn_blocking(move || {
                use std::io::Write;
                (&*f_clone).write_all(&c)
            })
            .await
            .map_err(std::io::Error::other)
            .and_then(|r| r)
            .map_err(io)?;
            if let Src::File(_, len) = src {
                *len = n;
            }
        }

        match file_state {
            Some((_, src)) => Ok(src),
            None => Ok(Src::Mem(Bytes::from(mem))),
        }
    }

    pub(crate) fn len(&self) -> u64 {
        match self {
            Src::Mem(b) => b.len() as u64,
            Src::File(_, n) => *n,
        }
    }
    pub(crate) async fn slice(&self, off: u64, len: u64) -> Result<Bytes> {
        match self {
            Src::Mem(b) => Ok(b.slice(off as usize..(off + len) as usize)),
            Src::File(p, _) => {
                let p = p.clone();
                tokio::task::spawn_blocking(move || {
                    use std::os::unix::fs::FileExt;
                    let f = std::fs::File::open(p)?;
                    let mut buf = vec![0u8; len as usize];
                    f.read_exact_at(&mut buf, off)?;
                    Ok::<_, std::io::Error>(Bytes::from(buf))
                })
                .await
                .map_err(std::io::Error::other)
                .and_then(|r| r)
                .map_err(|e| StorageError::Backend(format!("spool read: {e}")))
            }
        }
    }
}

impl Drop for Src {
    fn drop(&mut self) {
        if let Src::File(p, _) = self {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream_of(chunks: Vec<&'static [u8]>) -> ByteStream {
        futures::stream::iter(chunks.into_iter().map(|b| Ok(Bytes::from_static(b)))).boxed()
    }

    #[tokio::test]
    async fn spool_keeps_small_payload_in_memory_without_disk_dir() {
        let mut s = stream_of(vec![b"hello ", b"onedrive"]);
        // Even with no writable dirs at all, payloads within mem_limit stay in RAM.
        let src = Src::spool_with(&mut s, "test", 1024, Vec::new())
            .await
            .expect("small payload should stay in memory");
        assert!(matches!(src, Src::Mem(_)));
        assert_eq!(src.len(), 14);
        assert_eq!(
            src.slice(0, 14).await.unwrap(),
            Bytes::from_static(b"hello onedrive")
        );
        assert_eq!(
            src.slice(6, 8).await.unwrap(),
            Bytes::from_static(b"onedrive")
        );
    }

    #[tokio::test]
    async fn spool_creates_missing_temp_dir_and_spills_to_disk() {
        let base = tempfile::tempdir().unwrap();
        let missing = base.path().join("deleted-task-tmpdir/nested");
        assert!(!missing.exists());

        let mut s = stream_of(vec![b"aaaa", b"bbbb", b"cccc"]);
        let src = Src::spool_with(&mut s, "onedrive", 6, vec![missing.clone()])
            .await
            .expect("spool should auto-create missing temp dir");
        assert!(missing.is_dir());
        let file_path = match &src {
            Src::File(p, n) => {
                assert_eq!(*n, 12);
                assert!(p.starts_with(&missing));
                assert!(p.exists());
                p.clone()
            }
            Src::Mem(_) => panic!("expected spilled file"),
        };
        assert_eq!(
            src.slice(0, 12).await.unwrap(),
            Bytes::from_static(b"aaaabbbbcccc")
        );
        assert_eq!(src.slice(4, 4).await.unwrap(), Bytes::from_static(b"bbbb"));
        drop(src);
        assert!(
            !file_path.exists(),
            "spool temp file must be removed on drop"
        );
    }

    #[tokio::test]
    async fn spool_falls_back_when_primary_candidate_is_uncreatable() {
        let base = tempfile::tempdir().unwrap();
        // A regular file blocks create_dir_all under it, forcing fallback to the next candidate.
        let blocker = base.path().join("not-a-dir");
        std::fs::write(&blocker, b"x").unwrap();
        let bad_dir = blocker.join("sub");
        let fallback_dir = base.path().join("fallback");

        let mut s = stream_of(vec![b"0123456789", b"abcdef"]);
        let src = Src::spool_with(&mut s, "onedrive", 4, vec![bad_dir, fallback_dir.clone()])
            .await
            .expect("spool should fall back to next writable dir");
        match &src {
            Src::File(p, n) => {
                assert_eq!(*n, 16);
                assert!(p.starts_with(&fallback_dir));
            }
            Src::Mem(_) => panic!("expected spilled file"),
        }
        assert_eq!(
            src.slice(0, 16).await.unwrap(),
            Bytes::from_static(b"0123456789abcdef")
        );
    }
}

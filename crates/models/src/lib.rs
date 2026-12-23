//! Network access is confined to user-initiated public repository operations.
use anyhow::{Context, Result, ensure};
use reqwest::{Client, Url};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::io::AsyncWriteExt;

#[derive(Clone, Debug)]
pub struct Artifact {
    pub name: String,
    pub bytes: u64,
    pub repo: String,
    revision: String,
    hash: String,
}
fn allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.host_str().is_some_and(|h| {
            h == "huggingface.co" || h.ends_with(".huggingface.co") || h.ends_with(".hf.co")
        })
}
fn client() -> Result<Client> {
    Ok(Client::builder()
        .https_only(true)
        .no_proxy()
        .connect_timeout(Duration::from_secs(8))
        .read_timeout(Duration::from_secs(45))
        .redirect(reqwest::redirect::Policy::custom(|a| {
            if a.previous().len() < 6 && allowed(a.url()) {
                a.follow()
            } else {
                a.error("Unexpected repository redirect")
            }
        }))
        .build()?)
}
fn segment(s: &str) -> bool {
    !s.is_empty()
        && s.len() < 200
        && !s.starts_with('.')
        && !s.ends_with('.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
fn valid_repo(s: &str) -> bool {
    s.split('/').count() == 2 && s.split('/').all(segment)
}
fn hex(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn parse(repo: &str, v: Value) -> Result<Vec<Artifact>> {
    ensure!(valid_repo(repo), "Expected owner/repository");
    let revision = v["sha"]
        .as_str()
        .filter(|s| hex(s, 40))
        .context("Missing repository revision")?;
    let mut entries = vec![];
    for f in v["siblings"].as_array().context("No files")? {
        let Some(name) = f["rfilename"].as_str() else {
            continue;
        };
        if !name.split('/').all(segment)
            || ![".gguf", ".safetensors"]
                .iter()
                .any(|ext| name.to_lowercase().ends_with(ext))
        {
            continue;
        }
        let Some(hash) = f["lfs"]["sha256"].as_str().filter(|s| hex(s, 64)) else {
            continue;
        };
        let Some(bytes) = f["size"].as_u64().filter(|n| *n > 0) else {
            continue;
        };
        entries.push(Artifact {
            name: name.into(),
            repo: repo.into(),
            bytes,
            hash: hash.to_lowercase(),
            revision: revision.into(),
        })
    }
    ensure!(
        !entries.is_empty(),
        "No GGUF or SafeTensors files with size and SHA-256 metadata"
    );
    Ok(entries)
}
pub async fn list(repo: String) -> Result<Vec<Artifact>> {
    ensure!(valid_repo(&repo), "Expected owner/repository");
    let mut r = client()?
        .get(format!(
            "https://huggingface.co/api/models/{repo}?blobs=true"
        ))
        .send()
        .await?
        .error_for_status()?;
    let mut buf = Vec::new();
    while let Some(chunk) = r.chunk().await? {
        ensure!(
            buf.len() + chunk.len() <= 16 * 1024 * 1024,
            "Repository metadata too large"
        );
        buf.extend_from_slice(&chunk)
    }
    parse(&repo, serde_json::from_slice(&buf)?)
}
impl Artifact {
    pub async fn download(self, folder: PathBuf, progress: Arc<AtomicU64>) -> Result<PathBuf> {
        ensure!(
            folder.is_absolute() && folder.is_dir(),
            "Choose an existing absolute destination directory"
        );
        ensure!(
            valid_repo(&self.repo) && self.name.split('/').all(segment),
            "Invalid file path"
        );
        let dest = folder.join(self.name.rsplit('/').next().unwrap());
        ensure!(!dest.try_exists()?, "File already exists");
        let r = client()?
            .get(format!(
                "https://huggingface.co/{}/resolve/{}/{}",
                self.repo, self.revision, self.name
            ))
            .send()
            .await?
            .error_for_status()?;
        self.write_verified(dest, progress, r).await
    }
    async fn write_verified(
        self,
        dest: PathBuf,
        progress: Arc<AtomicU64>,
        mut r: reqwest::Response,
    ) -> Result<PathBuf> {
        let folder = dest.parent().context("Missing target directory")?;
        let (file, guard) = tempfile::Builder::new()
            .suffix(".part")
            .tempfile_in(folder)?
            .into_parts();
        let mut out = tokio::fs::File::from_std(file);
        let mut digest = Sha256::new();
        let mut count = 0;
        while let Some(chunk) = r.chunk().await? {
            count += chunk.len() as u64;
            ensure!(count <= self.bytes, "File exceeds expected size");
            digest.update(&chunk);
            out.write_all(&chunk).await?;
            progress.store(count, Ordering::Relaxed);
        }
        ensure!(
            count == self.bytes && format!("{:x}", digest.finalize()) == self.hash,
            "Size or SHA-256 mismatch"
        );
        out.flush().await?;
        out.sync_all().await?;
        drop(out);
        guard
            .persist_noclobber(&dest)
            .context("Failed to publish verified file without replacing an existing file")?;
        Ok(dest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn limits() {
        assert!(!valid_repo("../test"));
        assert!(!valid_repo("a/b/c"));
        assert!(!valid_repo("a/%2e"));
        for url in [
            "https://huggingface.co.evil.example",
            "http://huggingface.co",
            "https://127.0.0.1",
        ] {
            assert!(!allowed(&url.parse().unwrap()))
        }
        assert!(allowed(&"https://cas-bridge.xethub.hf.co".parse().unwrap()));
    }
    #[test]
    fn catalog() {
        let files = ["a.gguf", "b/model.safetensors", "../c.gguf", "d.exe"]
            .map(|s| serde_json::json!({"rfilename":s,"size":123,"lfs":{"sha256":"a".repeat(64)}}));
        let entries = parse(
            "owner/repo",
            serde_json::json!({"sha":"a".repeat(40),"siblings":files}),
        )
        .unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].bytes, 123);
    }

    #[tokio::test]
    async fn verify_before_publish() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let folder =
            std::env::temp_dir().join(format!("wb-hash-{}-{}", std::process::id(), address.port()));
        std::fs::create_dir(&folder).unwrap();
        let dest = folder.join("fixture.gguf");
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut socket, _) = listener.accept().unwrap();
                let mut buf = [0; 1024];
                let _ = socket.read(&mut buf).unwrap();
                socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 4\r\n\r\ntest",
                    )
                    .unwrap();
            }
        });
        for i in 0..3 {
            let response = Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .get(format!("http://{address}"))
                .send()
                .await
                .unwrap();
            let a = Artifact {
                name: "fixture.gguf".into(),
                repo: "owner/repo".into(),
                revision: "a".repeat(40),
                bytes: 4,
                hash: if i == 0 {
                    "0".repeat(64)
                } else {
                    format!("{:x}", Sha256::digest(b"test"))
                },
            };
            let r = a
                .write_verified(dest.clone(), Arc::default(), response)
                .await;
            assert_eq!(r.is_ok(), i == 1, "{r:?}");
            assert_eq!(dest.exists(), i > 0);
        }
        server.join().unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"test");
        std::fs::remove_file(dest).unwrap();
        std::fs::remove_dir(folder).unwrap();
    }
}

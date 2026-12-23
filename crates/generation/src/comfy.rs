use super::*;
use anyhow::bail;
use futures_util::StreamExt;
use reqwest::{Client, RequestBuilder, multipart};
use std::{
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::{oneshot, watch};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use uuid::Uuid;

#[derive(Default)]
pub struct Catalog {
    pub checkpoints: Vec<String>,
    pub samplers: Vec<String>,
    pub schedulers: Vec<String>,
    pub inputs: Vec<String>,
    pub vaes: Vec<String>,
    pub loras: Vec<String>,
    pub controls: Vec<String>,
}
impl Catalog {
    fn read(v: &Value) -> Self {
        let list = |class: &str, key: &str| {
            let spec = &v[class]["input"]["required"][key];
            spec[0]
                .as_array()
                .or_else(|| spec[1]["options"].as_array())
                .into_iter()
                .flatten()
                .filter_map(|s| s.as_str().map(String::from))
                .collect()
        };
        Self {
            checkpoints: list("CheckpointLoaderSimple", "ckpt_name"),
            samplers: list("KSampler", "sampler_name"),
            schedulers: list("KSampler", "scheduler"),
            inputs: list("LoadImage", "image"),
            vaes: list("VAELoader", "vae_name"),
            loras: list("LoraLoader", "lora_name"),
            controls: list("ControlNetLoader", "control_net_name"),
        }
    }
}
#[derive(Default, Clone)]
pub struct Progress {
    pub prompt: String,
    pub status: String,
    pub fraction: Option<f32>,
    pub preview: Option<std::sync::Arc<Vec<u8>>>,
}
#[derive(Debug)]
pub enum Outcome {
    Saved(Vec<String>),
    Cancelled,
}
mod video;
pub use video::Video;
pub struct Comfy {
    video: bool,
    http: Client,
    port: u16,
}
fn decode(bytes: &[u8]) -> Result<image::DynamicImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader.decode()?)
}
pub fn resized(bytes: &[u8], size: u32) -> Result<RgbaImage> {
    Ok(decode(bytes)?.thumbnail(size, size).into_rgba8())
}
pub fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut buf = Vec::new();
    let file = std::fs::File::open(path)?;
    ensure!(file.metadata()?.is_file(), "Expected a regular file");
    file.take(limit + 1).read_to_end(&mut buf)?;
    ensure!(buf.len() as u64 <= limit, "File exceeds size limit");
    Ok(buf)
}
pub fn asset(folder: &Path, name: &str) -> Result<PathBuf> {
    ensure!(
        safe_relative(name) && !name.contains(['/', '\\']) && name.ends_with(".png"),
        "Invalid asset name"
    );
    Ok(folder.join(name))
}
fn save(folder: &Path, bytes: &[u8]) -> Result<String> {
    let decoded = decode(bytes)?;
    std::fs::create_dir_all(folder)?;
    let name = format!("{}.png", Uuid::new_v4());
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    if image::guess_format(bytes)? == image::ImageFormat::Png {
        file.write_all(bytes)?
    } else {
        decoded.write_to(&mut file, image::ImageFormat::Png)?
    }
    file.flush()?;
    file.persist_noclobber(asset(folder, &name)?)?;
    Ok(name)
}
async fn bytes(req: RequestBuilder, max: usize) -> Result<Vec<u8>> {
    let mut r = req.send().await.context("ComfyUI connection failed")?;
    let status = r.status();
    let mut buf = Vec::new();
    while let Some(chunk) = r.chunk().await? {
        ensure!(buf.len() + chunk.len() <= max, "ComfyUI response too large");
        buf.extend_from_slice(&chunk)
    }
    ensure!(
        status.is_success(),
        "ComfyUI HTTP {status}: {}",
        String::from_utf8_lossy(&buf)
            .chars()
            .take(900)
            .collect::<String>()
    );
    Ok(buf)
}
async fn json(req: RequestBuilder) -> Result<Value> {
    Ok(serde_json::from_slice(
        &bytes(req, 32 * 1024 * 1024).await?,
    )?)
}
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
impl Comfy {
    pub fn local(port: u16) -> Result<Self> {
        ensure!(port > 0, "Invalid port");
        Ok(Self {
            video: false,
            port,
            http: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(3))
                .timeout(Duration::from_secs(30))
                .build()?,
        })
    }
    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }
    pub async fn discover(&self) -> Result<Catalog> {
        let info = json(self.http.get(self.url("/object_info"))).await?;
        ensure!(
            info["SaveImage"].is_object(),
            "Expected ComfyUI node definitions"
        );
        Ok(Catalog::read(&info))
    }
    pub async fn upload(&self, path: PathBuf) -> Result<String> {
        let (raw, ext) = tokio::task::spawn_blocking(move || -> Result<_> {
            let raw = read_bounded(&path, 64 * 1024 * 1024)?;
            decode(&raw)?;
            let ext = image::guess_format(&raw)?.extensions_str()[0];
            Ok((raw, ext))
        })
        .await??;
        let part =
            multipart::Part::bytes(raw).file_name(format!("workbench-{}.{ext}", Uuid::new_v4()));
        let v = json(
            self.http
                .post(self.url("/upload/image"))
                .multipart(multipart::Form::new().part("image", part)),
        )
        .await?;
        let name = v["name"].as_str().context("Missing uploaded image name")?;
        ensure!(safe_relative(name), "Invalid uploaded filename");
        Ok(name.to_owned())
    }
    pub async fn cancel(&self, id: &str) -> Result<()> {
        ensure!(valid_id(id), "Invalid prompt ID");
        bytes(
            self.http
                .post(self.url("/queue"))
                .json(&json!({"delete":[id]})),
            1024 * 1024,
        )
        .await?;
        let active = || async {
            let state = json(self.http.get(self.url("/queue"))).await?;
            Ok::<bool, anyhow::Error>(
                state["queue_running"]
                    .as_array()
                    .context("Missing running queue")?
                    .iter()
                    .any(|entry| entry[1] == id),
            )
        };
        if active().await? {
            bytes(
                self.http
                    .post(self.url("/interrupt"))
                    .json(&json!({"prompt_id":id})),
                1024 * 1024,
            )
            .await?;
            tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    if !active().await? {
                        return Ok::<(), anyhow::Error>(());
                    }
                }
            })
            .await
            .context("Server did not confirm interruption")??;
        }
        Ok(())
    }
    async fn history(&self, id: &str) -> Result<Option<Value>> {
        ensure!(valid_id(id), "Invalid prompt ID");
        let mut data = json(self.http.get(self.url(&format!("/history/{id}")))).await?;
        Ok(data.get_mut(id).map(Value::take))
    }
    pub async fn recover(&self, id: &str, dir: &Path) -> Result<Outcome> {
        let row = self
            .history(id)
            .await?
            .context("No completed result yet. Check ComfyUI history.")?;
        validate_status(&row)?;
        self.collect(&row, dir).await.map(Outcome::Saved)
    }
    pub async fn run(
        &self,
        graph: Value,
        dir: PathBuf,
        updates: watch::Sender<Progress>,
        mut stop: oneshot::Receiver<()>,
    ) -> Result<Outcome> {
        let client = Uuid::new_v4().to_string();
        let socket = tokio::time::timeout(
            Duration::from_secs(3),
            connect_async(format!("ws://127.0.0.1:{}/ws?clientId={client}", self.port)),
        )
        .await;
        if !matches!(stop.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
            return Ok(Outcome::Cancelled);
        }
        let v = json(
            self.http
                .post(self.url("/prompt"))
                .json(&json!({"prompt":graph,"client_id":client})),
        )
        .await?;
        let id = v["prompt_id"]
            .as_str()
            .filter(|s| valid_id(s))
            .with_context(|| format!("Submission rejected: {v}"))?;
        updates.send_modify(|p| {
            p.prompt = id.to_string();
            p.status = "Queued on server".into()
        });
        let mut socket = socket.ok().and_then(Result::ok).map(|p| p.0);
        let mut tick = tokio::time::interval(Duration::from_millis(850));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut failures = 0;
        loop {
            tokio::select! {
                biased;
                _ = &mut stop => {
                    self.cancel(id).await.context("Cancellation not confirmed. Check ComfyUI")?;
                    return Ok(Outcome::Cancelled);
                }
                _ = tick.tick() => {
                    match self.history(id).await {
                        Ok(Some(row)) => {
                            validate_status(&row)?;
                            updates.send_modify(|p| {
                                p.status="Saving outputs".into();
                                p.fraction=None;
                            });
                            return self.collect(&row,&dir).await.map(Outcome::Saved);
                        }
                        Ok(None) => failures = 0,
                        Err(e) => {
                            failures += 1;
                            if failures >= 3 {
                                return Err(e.context("Lost history connection. Check server before retrying"));
                            }
                        }
                    }
                }
                msg = async { socket.as_mut().unwrap().next().await }, if socket.is_some() => {
                    match msg {
                        Some(Ok(Message::Text(t))) => {
                            if let Ok(v)=serde_json::from_str::<Value>(&t) {
                                progress(&v,id,&updates)?;
                            }
                        }
                        Some(Ok(Message::Binary(data))) => preview(&data, &updates),
                        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => socket=None,
                        _ => ()
                    }
                }
            }
        }
    }
    async fn collect(&self, row: &Value, dir: &Path) -> Result<Vec<String>> {
        if self.video {
            return self.videos(row, dir).await;
        }
        let mut files = vec![];
        for node in row["outputs"]
            .as_object()
            .context("Missing workflow outputs")?
            .values()
        {
            for item in node["images"].as_array().into_iter().flatten() {
                let kind = item["type"].as_str().unwrap_or("output");
                if kind != "output" {
                    continue;
                }
                ensure!(files.len() < 64, "Too many images in batch");
                let filename = item["filename"].as_str().context("Missing filename")?;
                let folder = item["subfolder"].as_str().unwrap_or("");
                ensure!(
                    safe_relative(filename) && (folder.is_empty() || safe_relative(folder)),
                    "Invalid output path"
                );
                let raw = bytes(
                    self.http.get(self.url("/view")).query(&[
                        ("filename", filename),
                        ("subfolder", folder),
                        ("type", kind),
                    ]),
                    128 * 1024 * 1024,
                )
                .await?;
                let folder = dir.to_owned();
                files.push(tokio::task::spawn_blocking(move || save(&folder, &raw)).await??);
            }
        }
        ensure!(
            !files.is_empty(),
            "No saved images. Include a SaveImage output node."
        );
        Ok(files)
    }
}
fn progress(v: &Value, id: &str, tx: &watch::Sender<Progress>) -> Result<()> {
    let data = &v["data"];
    if data["prompt_id"] != id {
        return Ok(());
    }
    match v["type"].as_str() {
        Some("progress") => {
            if let (Some(n), Some(max)) = (data["value"].as_f64(), data["max"].as_f64())
                && max > 0.
            {
                tx.send_modify(|p| {
                    p.fraction = Some((n / max).clamp(0., 1.) as f32);
                    p.status = format!("Step {n} / {max}")
                })
            }
        }
        Some("executing") => tx.send_modify(|p| {
            p.status = format!("Executing node {}", data["node"]);
            p.fraction = None
        }),
        Some("execution_error") => bail!("Execution failed: {}", data["exception_message"]),
        Some("execution_interrupted") => bail!("Interrupted by server"),
        _ => (),
    }
    Ok(())
}

fn validate_status(row: &Value) -> Result<()> {
    if row["status"]["status_str"] == "error" {
        bail!(
            "ComfyUI execution failed: {}",
            row["status"]["messages"]
                .to_string()
                .chars()
                .take(900)
                .collect::<String>()
        )
    }
    ensure!(
        row["status"]["completed"] != false,
        "Workflow interrupted or incomplete"
    );
    Ok(())
}
fn preview(data: &[u8], tx: &watch::Sender<Progress>) {
    if data.len() > 8 && data.len() < 8 * 1024 * 1024 && data[..4] == 1u32.to_be_bytes() {
        tx.send_modify(|p| p.preview = Some(std::sync::Arc::new(data[8..].to_vec())))
    }
}
#[test]
fn websocket_updates() {
    let (tx, rx) = watch::channel(Progress::default());
    let frame = json!({"type":"progress","data":{"prompt_id":"abc","value":2,"max":8}});
    progress(&frame, "other", &tx).unwrap();
    assert_eq!(rx.borrow().fraction, None);
    progress(&frame, "abc", &tx).unwrap();
    assert_eq!(rx.borrow().fraction, Some(0.25));
    preview(&[0, 0, 0, 1, 0, 0, 0, 2, 9, 10], &tx);
    assert_eq!(rx.borrow().preview.as_ref().unwrap().as_slice(), [9, 10]);
    assert!(validate_status(&json!({"status":{"status_str":"error"}})).is_err());
}

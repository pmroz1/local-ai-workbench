use super::*;
use tokio::io::AsyncWriteExt;
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Video {
    pub text: bool,
    pub prompt: String,
    pub image: String,
    pub checkpoint: String,
    pub svd: String,
    pub frames: u32,
    pub fps: u32,
    pub seed: u64,
    pub steps: u32,
    pub motion: u32,
}
impl Default for Video {
    fn default() -> Self {
        Self {
            text: true,
            prompt: String::new(),
            image: String::new(),
            checkpoint: String::new(),
            svd: String::new(),
            frames: 14,
            fps: 6,
            seed: 42,
            steps: 20,
            motion: 127,
        }
    }
}
impl Video {
    pub fn graph(&self) -> Result<Value> {
        ensure!(
            !self.svd.trim().is_empty(),
            "Enter the SVD checkpoint filename"
        );
        let mut g = if self.text {
            ensure!(!self.prompt.trim().is_empty(), "Enter a prompt");
            let mut nodes = Draft {
                positive: self.prompt.clone(),
                checkpoint: self.checkpoint.clone(),
                width: 1024,
                height: 576,
                steps: self.steps,
                seed: self.seed,
                ..Default::default()
            }
            .graph()?;
            nodes.as_object_mut().unwrap().remove("9");
            nodes
        } else {
            ensure!(
                safe_relative(&self.image),
                "Upload or select a ComfyUI input image"
            );
            json!({"8":{"class_type":"LoadImage","inputs":{"image":self.image}}})
        };
        g["20"] = json!({"class_type":"ImageOnlyCheckpointLoader","inputs":{"ckpt_name":self.svd}});
        g["21"] = json!({"class_type":"SVD_img2vid_Conditioning","inputs":{"clip_vision":["20",1],"vae":["20",2],"init_image":["8",0],"width":1024,"height":576,"video_frames":self.frames,"motion_bucket_id":self.motion,"fps":self.fps,"augmentation_level":0.0}});
        g["22"] = json!({"class_type":"VideoLinearCFGGuidance","inputs":{"model":["20",0],"min_cfg":1.0}});
        g["23"] = json!({"class_type":"KSampler","inputs":{"model":["22",0],"positive":["21",0],"negative":["21",1],"latent_image":["21",2],"steps":self.steps,"cfg":2.5,"seed":self.seed,"sampler_name":"euler","scheduler":"karras","denoise":1.0}});
        g["24"] = json!({"class_type":"VAEDecode","inputs":{"samples":["23",0],"vae":["20",2]}});
        g["25"] = json!({"class_type":"CreateVideo","inputs":{"images":["24",0],"fps":self.fps}});
        g["26"] = json!({"class_type":"SaveVideo","inputs":{"video":["25",0],"filename_prefix":"WorkbenchVideo","format":"mp4","codec":"h264"}});
        Ok(g)
    }
}
fn matches_format(ext: &str, b: &[u8]) -> bool {
    match ext {
        "mp4" | "mov" => b.get(4..8) == Some(b"ftyp"),
        "webm" | "mkv" => b.starts_with(&[26, 69, 223, 163]),
        "gif" => b.starts_with(b"GIF89a") || b.starts_with(b"GIF87a"),
        _ => false,
    }
}
impl Comfy {
    pub fn video(port: u16) -> Result<Self> {
        let mut c = Self::local(port)?;
        c.video = true;
        Ok(c)
    }
    pub(super) async fn videos(&self, row: &Value, dir: &Path) -> Result<Vec<String>> {
        let mut files = vec![];
        let mut seen = std::collections::HashSet::new();
        tokio::fs::create_dir_all(dir).await?;
        for node in row["outputs"]
            .as_object()
            .context("Missing outputs")?
            .values()
        {
            for item in ["videos", "gifs", "images", "video"]
                .iter()
                .filter_map(|k| node[*k].as_array())
                .flatten()
                .collect::<Vec<_>>()
            {
                if item["type"].as_str().is_some_and(|k| k != "output") {
                    continue;
                }
                let Some(name) = item["filename"].as_str() else {
                    continue;
                };
                let sub = item["subfolder"].as_str().unwrap_or("");
                let ext = name
                    .rsplit('.')
                    .next()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if !matches!(ext.as_str(), "mp4" | "mov" | "mkv" | "webm" | "gif")
                    || !seen.insert((name, sub))
                {
                    continue;
                }
                ensure!(
                    files.len() < 8
                        && safe_relative(name)
                        && (sub.is_empty() || safe_relative(sub)),
                    "Invalid path or too many video outputs"
                );
                let mut response = self
                    .http
                    .get(self.url("/view"))
                    .query(&[("filename", name), ("subfolder", sub), ("type", "output")])
                    .timeout(Duration::from_secs(600))
                    .send()
                    .await?
                    .error_for_status()?;
                let (file, guard) = tempfile::NamedTempFile::new_in(dir)?.into_parts();
                let mut dest = tokio::fs::File::from_std(file);
                let mut header = Vec::new();
                let mut size = 0u64;
                while let Some(chunk) = response.chunk().await? {
                    size += chunk.len() as u64;
                    ensure!(size <= 2 * 1024 * 1024 * 1024, "Video exceeds 2 GiB");
                    if header.len() < 16 {
                        header.extend(chunk.iter().take(16 - header.len()).copied())
                    }
                    dest.write_all(&chunk).await?;
                }
                ensure!(matches_format(&ext, &header), "Unexpected video container");
                dest.flush().await?;
                drop(dest);
                let filename = format!("{}.{}", Uuid::new_v4(), ext);
                guard.persist_noclobber(dir.join(&filename))?;
                files.push(filename)
            }
        }
        ensure!(
            !files.is_empty(),
            "No video outputs found. Include SaveVideo or a compatible output node."
        );
        Ok(files)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn graphs() {
        let mut v = Video {
            svd: "svd.safetensors".into(),
            checkpoint: "image.safetensors".into(),
            prompt: "fixture".into(),
            ..Default::default()
        };
        let g = v.graph().unwrap();
        assert_eq!(g["8"]["class_type"], "VAEDecode");
        assert!(g.get("9").is_none());
        v.text = false;
        assert!(v.graph().is_err());
        v.image = "image.png".into();
        let g = v.graph().unwrap();
        assert_eq!(g["8"]["class_type"], "LoadImage");
        assert_eq!(g["26"]["class_type"], "SaveVideo");
        assert!(!matches_format("mp4", b"bad"));
    }
    #[tokio::test]
    #[ignore = "Requires ComfyUI at 18188"]
    async fn live_video() -> Result<()> {
        let c = Comfy::video(18188)?;
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/video-smoke");
        let graph = parse(include_str!("../../../../assets/video-diagnostic-api.json"))?;
        let (tx, rx) = watch::channel(Progress::default());
        let (_keep, stop) = oneshot::channel();
        let Outcome::Saved(v) =
            tokio::time::timeout(Duration::from_secs(60), c.run(graph, dir.clone(), tx, stop))
                .await??
        else {
            bail!("Cancelled")
        };
        assert_eq!(v.len(), 1);
        assert!(dir.join(&v[0]).metadata()?.len() > 128);
        let id = rx.borrow().prompt.clone();
        let Outcome::Saved(copy) = c.recover(&id, &dir).await? else {
            bail!("Cancelled")
        };
        assert_eq!(
            std::fs::read(dir.join(&v[0]))?,
            std::fs::read(dir.join(&copy[0]))?
        );
        Ok(())
    }
}

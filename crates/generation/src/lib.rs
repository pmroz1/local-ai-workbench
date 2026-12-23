//! ComfyUI API graphs and dispatch policy.
use anyhow::{Context, Result, ensure};
pub use image::RgbaImage;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Default, Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    Text,
    Image,
    Inpaint,
    Outpaint,
    Upscale,
    Workflow,
}
impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Text => "Text to image",
            Self::Image => "Image to image",
            Self::Inpaint => "Inpaint",
            Self::Outpaint => "Outpaint",
            Self::Upscale => "Upscale",
            Self::Workflow => "API workflow",
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Draft {
    pub mode: Mode,
    pub positive: String,
    pub negative: String,
    pub checkpoint: String,
    pub vae: String,
    pub lora: String,
    pub strength: f32,
    pub control: String,
    pub input: String,
    pub seed: u64,
    pub width: u32,
    pub height: u32,
    pub steps: u32,
    pub batch: u32,
    pub cfg: f32,
    pub sampler: String,
    pub scheduler: String,
    pub denoise: f32,
    pub padding: u32,
    pub scale: f32,
    pub source: String,
}
impl Default for Draft {
    fn default() -> Self {
        Self {
            mode: Mode::Text,
            positive: String::new(),
            negative: String::new(),
            checkpoint: String::new(),
            vae: String::new(),
            lora: String::new(),
            strength: 1.,
            control: String::new(),
            input: String::new(),
            seed: 42,
            width: 512,
            height: 512,
            steps: 24,
            batch: 1,
            cfg: 7.,
            sampler: "euler".into(),
            scheduler: "normal".into(),
            denoise: 0.65,
            padding: 128,
            scale: 2.,
            source: String::new(),
        }
    }
}
pub fn parse(source: &str) -> Result<Value> {
    ensure!(
        source.len() <= 4 * 1024 * 1024,
        "API workflow exceeds 4 MiB"
    );
    let mut root: Value = serde_json::from_str(source.trim_start_matches('\u{feff}'))
        .context("Invalid workflow JSON")?;
    if root["prompt"].is_object() {
        root = root["prompt"].take()
    }
    let nodes = root.as_object().context("Expected an API node map")?;
    ensure!(
        !nodes.is_empty() && nodes.len() <= 2048 && !root["nodes"].is_array(),
        "Export the workflow in ComfyUI API format"
    );
    for (id, node) in nodes {
        ensure!(
            node["class_type"].as_str().is_some_and(|s| !s.is_empty())
                && node["inputs"].is_object(),
            "Node {id} needs class_type and inputs. Export in API format"
        );
        if let Some(s) = node["inputs"]["filename_prefix"].as_str() {
            ensure!(safe_relative(s), "Invalid file prefix in {id}")
        }
    }
    Ok(root)
}
pub fn safe_relative(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with(['/', '\\'])
        && !s.contains([':', '\0'])
        && !s.split(['/', '\\']).any(|s| s == "..")
}
impl Draft {
    pub fn graph(&self) -> Result<Value> {
        if self.mode == Mode::Workflow {
            return parse(&self.source);
        }
        let mut g = json!({});
        if self.mode != Mode::Text {
            ensure!(safe_relative(&self.input), "Choose a ComfyUI input image");
            g["10"] = json!({"class_type":"LoadImage","inputs":{"image":self.input}});
        }
        if self.mode == Mode::Upscale {
            g["8"] = json!({"class_type":"ImageScaleBy","inputs":{"image":["10",0],"upscale_method":"lanczos","scale_by":self.scale}});
        } else {
            ensure!(!self.checkpoint.is_empty(), "Choose a checkpoint first");
            g["1"] = json!({"class_type":"CheckpointLoaderSimple","inputs":{"ckpt_name":self.checkpoint}});
            let mut model = "1";
            let mut vae = json!(["1", 2]);
            if !self.lora.is_empty() {
                g["11"] = json!({"class_type":"LoraLoader","inputs":{"model":["1",0],"clip":["1",1],"lora_name":self.lora,"strength_model":self.strength,"strength_clip":self.strength}});
                model = "11";
            }
            if !self.vae.is_empty() {
                g["12"] = json!({"class_type":"VAELoader","inputs":{"vae_name":self.vae}});
                vae = json!(["12", 0]);
            }
            for (id, text) in [("2", &self.positive), ("3", &self.negative)] {
                g[id] =
                    json!({"class_type":"CLIPTextEncode","inputs":{"text":text,"clip":[model,1]}})
            }
            let mut pos = json!(["2", 0]);
            let mut neg = json!(["3", 0]);
            if !self.control.is_empty() && self.mode != Mode::Text {
                g["13"] = json!({"class_type":"ControlNetLoader","inputs":{"control_net_name":self.control}});
                g["14"] = json!({"class_type":"ControlNetApplyAdvanced","inputs":{"positive":pos,"negative":neg,"control_net":["13",0],"image":["10",0],"strength":1,"start_percent":0,"end_percent":1,"vae":vae}});
                pos = json!(["14", 0]);
                neg = json!(["14", 1]);
            }
            g["4"] = match self.mode {
                Mode::Text => {
                    json!({"class_type":"EmptyLatentImage","inputs":{"width":self.width,"height":self.height,"batch_size":self.batch}})
                }
                Mode::Image => {
                    json!({"class_type":"VAEEncode","inputs":{"pixels":["10",0],"vae":vae}})
                }
                _ => {
                    let mut pixels = "10";
                    if self.mode == Mode::Outpaint {
                        let p = self.padding;
                        g["15"] = json!({"class_type":"ImagePadForOutpaint","inputs":{"image":["10",0],"left":p,"top":p,"bottom":p,"right":p,"feathering":32}});
                        pixels = "15";
                    }
                    json!({"class_type":"VAEEncodeForInpaint","inputs":{"pixels":[pixels,0],"mask":[pixels,1],"vae":vae,"grow_mask_by":6}})
                }
            };
            let denoise = if self.mode == Mode::Text {
                1.
            } else {
                self.denoise
            };
            g["5"] = json!({"class_type":"KSampler","inputs":{"model":[model,0],"seed":self.seed,"steps":self.steps,"cfg":self.cfg,"sampler_name":self.sampler,"scheduler":self.scheduler,"positive":pos,"negative":neg,"latent_image":["4",0],"denoise":denoise}});
            g["8"] = json!({"class_type":"VAEDecode","inputs":{"samples":["5",0],"vae":vae}});
        }
        g["9"] = json!({"class_type":"SaveImage","inputs":{"images":["8",0],"filename_prefix":"Workbench"}});
        Ok(g)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    pub parallel: usize,
    pub ram: f64,
    pub vram: f64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            parallel: 1,
            ram: 1.,
            vram: 0.,
        }
    }
}
impl Limits {
    pub fn gate(
        &self,
        active: usize,
        chat: bool,
        free_ram: Option<f64>,
        free_vram: Option<f64>,
    ) -> std::result::Result<(), &'static str> {
        if chat {
            return Err("Waiting for inference or model management");
        }
        if active >= self.parallel.clamp(1, 4) {
            return Err("Submission limit reached");
        }
        if self.ram > 0. && free_ram.is_none_or(|n| n < self.ram) {
            return Err("Waiting for available RAM");
        }
        if self.vram > 0. && free_vram.is_none_or(|n| n < self.vram) {
            return Err("Waiting for free VRAM or NVML");
        }
        if active > 0 && free_vram.is_none_or(|n| n < self.vram.max(2.)) {
            return Err("Serial mode • low or unknown VRAM");
        }
        Ok(())
    }
}
#[cfg(test)]
mod graph_tests {
    use super::*;
    #[test]
    fn imports() {
        assert!(parse(r#"{"nodes":[]}"#).is_err());
        assert!(
            parse(r#"{"1":{"class_type":"SaveImage","inputs":{"filename_prefix":"../x"}}}"#)
                .is_err()
        );
        assert_eq!(
            parse(r#"{"prompt":{"1":{"class_type":"EmptyImage","inputs":{}}}}"#).unwrap()["1"]["class_type"],
            "EmptyImage"
        );
    }
    #[test]
    fn graphs() {
        let mut d = Draft {
            checkpoint: "m".into(),
            lora: "l".into(),
            vae: "v".into(),
            batch: 3,
            ..Default::default()
        };
        let g = d.graph().unwrap();
        assert_eq!(g["4"]["inputs"]["batch_size"], 3);
        assert_eq!(g["5"]["inputs"]["model"][0], "11");
        assert_eq!(g["8"]["inputs"]["vae"][0], "12");
        d.mode = Mode::Image;
        assert!(d.graph().is_err());
        d.input = "sample.png".into();
        d.control = "c".into();
        for mode in [Mode::Image, Mode::Inpaint, Mode::Outpaint, Mode::Upscale] {
            d.mode = mode;
            let g = d.graph().unwrap();
            assert_eq!(parse(&g.to_string()).unwrap(), g);
            if mode == Mode::Outpaint {
                assert_eq!(g["4"]["inputs"]["mask"][0], "15");
                assert_eq!(g["5"]["inputs"]["positive"][0], "14")
            }
        }
    }
    #[test]
    fn resource_limits() {
        let l = Limits {
            parallel: 2,
            ..Default::default()
        };
        assert!(l.gate(0, true, Some(12.), None).is_err());
        assert!(l.gate(0, false, None, None).is_err());
        assert!(l.gate(0, false, Some(8.), None).is_ok());
        assert!(l.gate(1, false, Some(8.), None).is_err());
        assert!(l.gate(1, false, Some(8.), Some(4.)).is_ok());
        assert!(l.gate(2, false, Some(8.), Some(4.)).is_err());
    }
}

mod comfy;
pub use comfy::*;
#[cfg(test)]
mod tests;

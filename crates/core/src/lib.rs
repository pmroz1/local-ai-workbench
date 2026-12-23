use serde::{Deserialize, Serialize};
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct Message {
    pub role: String,
    pub content: String,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Chat {
    #[serde(default)]
    pub collection: Option<i64>,
    #[serde(default)]
    pub evidence: std::collections::BTreeMap<usize, Vec<Source>>,
    #[serde(default)]
    pub tuning: Tuning,
    pub messages: Vec<Message>,
    pub draft: String,
    pub model: String,
    pub system: String,
    pub state: String,
}
impl Chat {
    pub fn title(&self) -> String {
        self.messages
            .first()
            .map(|m| {
                m.content
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(32)
                    .collect()
            })
            .unwrap_or("New conversation".into())
    }
    pub fn start(&mut self) -> Vec<Message> {
        let mut history = Vec::new();
        if !self.system.trim().is_empty() {
            history.push(Message {
                role: "system".into(),
                content: self.system.clone(),
            });
        }
        self.messages.push(Message {
            role: "user".into(),
            content: std::mem::take(&mut self.draft),
        });
        history.extend(
            self.messages
                .iter()
                .filter(|m| !m.content.is_empty())
                .cloned(),
        );
        self.messages.push(Message {
            role: "assistant".into(),
            content: String::new(),
        });
        self.state = "Streaming".into();
        history
    }
}
#[derive(Debug)]
pub enum Event {
    Evidence(Vec<Source>),
    Models(Result<Vec<Model>, String>),
    Managed(Result<String, String>),
    Version(Backend, u16, String),
    Delta(String),
    Finished(Result<Option<(u64, f64)>, String>),
    Cancelled,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Backend {
    #[default]
    Ollama,
    LlamaCpp,
    LmStudio,
    Compatible,
}
impl Backend {
    pub const ALL: [Self; 4] = [
        Self::Ollama,
        Self::LlamaCpp,
        Self::LmStudio,
        Self::Compatible,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Ollama => "Ollama",
            Self::LlamaCpp => "llama.cpp",
            Self::LmStudio => "LM Studio",
            Self::Compatible => "Local OpenAI API",
        }
    }
    pub fn capabilities(self) -> Capabilities {
        Capabilities {
            context: self == Self::Ollama,
            extended: self != Self::Compatible,
            seed: self != Self::Compatible,
            json: self != Self::Compatible,
        }
    }
}
pub struct Capabilities {
    pub context: bool,
    pub extended: bool,
    pub seed: bool,
    pub json: bool,
}
#[derive(Clone, Default, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Tuning {
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    pub repeat: Option<f32>,
    pub limit: Option<u32>,
    pub context: Option<u32>,
    pub seed: Option<u32>,
    pub gpu: Option<u32>,
    pub json: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub bytes: Option<u64>,
    pub description: String,
    pub chat: bool,
    pub instances: Vec<String>,
    pub native: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Source {
    pub path: String,
    pub page: usize,
    pub chunk: usize,
    pub text: String,
    pub score: f32,
}
impl Source {
    pub fn label(&self) -> String {
        let name = std::path::Path::new(&self.path)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        if self.page == 0 {
            format!("{name} · passage {}", self.chunk)
        } else {
            format!("{name} · p. {} · passage {}", self.page, self.chunk)
        }
    }
}

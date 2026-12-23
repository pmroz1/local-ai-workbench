use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Response};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::{mpsc::UnboundedSender, oneshot};
use workbench_core::{Backend, Event, Message, Model, Tuning};

pub trait InferenceProvider: Sized {
    fn models(&self) -> impl Future<Output = Result<Vec<Model>>> + Send;
    fn generate(
        self,
        model: String,
        messages: Vec<Message>,
        tx: UnboundedSender<Event>,
        stop: oneshot::Receiver<()>,
    ) -> impl Future<Output = ()> + Send;
}
pub trait EmbeddingProvider: Sync {
    fn embed(
        &self,
        model: &str,
        inputs: &[String],
    ) -> impl Future<Output = Result<Vec<Vec<f32>>>> + Send;
}
impl EmbeddingProvider for Provider {
    async fn embed(&self, model: &str, inputs: &[String]) -> Result<Vec<Vec<f32>>> {
        ensure!(
            local_name(model) && !inputs.is_empty(),
            "Choose a local embedding model"
        );
        let native = self.kind == Backend::Ollama;
        let path = if native {
            "/api/embed"
        } else {
            "/v1/embeddings"
        };
        let mut body = json!({"model":model,"input":inputs});
        if native {
            body["truncate"] = json!(false)
        }
        let r = self
            .client
            .post(format!("{}{path}", self.base))
            .json(&body)
            .send()
            .await?;
        let mut data = Self::checked(r).await?.json::<Value>().await?;
        let vectors = if native {
            serde_json::from_value::<Vec<Vec<f32>>>(data["embeddings"].take())?
        } else {
            let items = data["data"]
                .as_array_mut()
                .context("Missing embedding data")?;
            let mut slots = vec![None; inputs.len()];
            for (pos, item) in items.iter_mut().enumerate() {
                let i = item["index"].as_u64().unwrap_or(pos as u64) as usize;
                ensure!(
                    i < slots.len() && slots[i].is_none(),
                    "Invalid embedding index"
                );
                slots[i] = Some(serde_json::from_value(item["embedding"].take())?);
            }
            slots
                .into_iter()
                .collect::<Option<Vec<_>>>()
                .context("Missing embedding")?
        };
        ensure!(vectors.len() == inputs.len(), "Embedding count mismatch");
        Ok(vectors)
    }
}
#[derive(Clone)]
pub struct Provider {
    client: Client,
    base: String,
    kind: Backend,
    pub tuning: Tuning,
}
impl Provider {
    pub fn local(port: u16) -> Result<Self> {
        Self::connect(Backend::Ollama, port)
    }
    pub fn connect(kind: Backend, port: u16) -> Result<Self> {
        Ok(Self {
            kind,
            tuning: Tuning::default(),
            base: format!("http://127.0.0.1:{port}"),
            client: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(4))
                .read_timeout(Duration::from_secs(180))
                .build()?,
        })
    }
    async fn checked(r: Response) -> Result<Response> {
        if !r.status().is_success() {
            bail!(
                "HTTP {}: {}",
                r.status(),
                r.text().await?.chars().take(400).collect::<String>()
            )
        }
        Ok(r)
    }
    async fn get(&self, path: &str) -> Result<Value> {
        let r = self
            .client
            .get(format!("{}{path}", self.base))
            .timeout(Duration::from_secs(8))
            .send()
            .await?;
        Ok(Self::checked(r).await?.json().await?)
    }
    pub async fn catalog(&self) -> Result<Vec<Value>> {
        let (path, key) = if self.kind == Backend::Ollama {
            ("/api/tags", "models")
        } else {
            ("/v1/models", "data")
        };
        Ok(self.get(path).await?[key]
            .as_array()
            .context("Missing model list")?
            .clone())
    }
    pub async fn manage(&self, id: &str, action: Action) -> Result<String> {
        ensure!(local_name(id), "Unavailable model");
        let (path, body) = match (self.kind, &action) {
            (Backend::Ollama, Action::Load) => (
                "/api/generate",
                json!({"model":id,"stream":false,"keep_alive":"10m"}),
            ),
            (Backend::Ollama, Action::Unload(_)) => (
                "/api/generate",
                json!({"model":id,"stream":false,"keep_alive":0}),
            ),
            (Backend::Ollama, Action::Delete) => ("/api/delete", json!({"model":id})),
            (Backend::LmStudio, Action::Load) => ("/api/v1/models/load", json!({"model":id})),
            (Backend::LmStudio, Action::Unload(instance)) => {
                ("/api/v1/models/unload", json!({"instance_id":instance}))
            }
            _ => bail!("Action unsupported by this runtime"),
        };
        let url = format!("{}{path}", self.base);
        let req = if action == Action::Delete {
            self.client.delete(url)
        } else {
            self.client.post(url)
        };
        let r = Self::checked(req.json(&body).send().await?).await?;
        if action != Action::Delete {
            let value: Value = r.json().await?;
            if let Some(e) = value.get("error") {
                bail!("{e}")
            }
        }
        Ok(format!("{action:?} completed for {id}"))
    }
    pub async fn info(&self) -> Result<String> {
        let path = match self.kind {
            Backend::Ollama => "/api/version",
            Backend::LlamaCpp => "/props",
            _ => bail!("No version endpoint"),
        };
        let value = self.get(path).await?;
        Ok(value["version"]
            .as_str()
            .or_else(|| value["build_info"].as_str())
            .unwrap_or("Version unavailable")
            .to_owned())
    }
    fn payload(&self, model: &str, messages: &[Message]) -> Value {
        let native = self.kind == Backend::Ollama;
        let t = &self.tuning;
        let cap = self.kind.capabilities();
        let mut body = json!({"model":model,"messages":messages,"stream":true});
        let mut options = json!({"temperature":t.temperature,"top_p":t.top_p});
        options[if native { "num_predict" } else { "max_tokens" }] = json!(t.limit);
        if cap.seed {
            options["seed"] = json!(t.seed)
        }
        if cap.extended {
            options["top_k"] = json!(t.top_k);
            options["repeat_penalty"] = json!(t.repeat)
        }
        if cap.context {
            options["num_ctx"] = json!(t.context);
            options["num_gpu"] = json!(t.gpu)
        }
        if cap.json && t.json {
            if native {
                body["format"] = json!("json")
            } else if self.kind == Backend::LmStudio {
                body["response_format"] = json!({"type":"json_schema","json_schema":{"name":"result","schema":{"type":"object","additionalProperties":true}}})
            } else {
                body["response_format"] = json!({"type":"json_object"})
            }
        }
        let map = options.as_object_mut().unwrap();
        map.retain(|_, v| !v.is_null());
        if native {
            body["options"] = options
        } else {
            body.as_object_mut().unwrap().append(map)
        }
        body
    }
    async fn stream(
        &self,
        model: String,
        messages: Vec<Message>,
        tx: &UnboundedSender<Event>,
    ) -> Result<Option<(u64, f64)>> {
        ensure!(local_name(&model), "Cloud models disabled");
        let native = self.kind == Backend::Ollama;
        let path = if native {
            "/api/chat"
        } else {
            "/v1/chat/completions"
        };
        let r = self
            .client
            .post(format!("{}{path}", self.base))
            .json(&self.payload(&model, &messages))
            .send()
            .await?;
        let mut response = Self::checked(r).await?;
        let mut line = Vec::new();
        loop {
            let chunk = response.chunk().await?;
            for segment in chunk
                .as_deref()
                .unwrap_or(b"\n")
                .split_inclusive(|b| *b == b'\n')
            {
                line.extend_from_slice(segment);
                ensure!(line.len() < 8 * 1024 * 1024, "Oversized stream frame");
                if !line.ends_with(b"\n") {
                    continue;
                }
                let frame = std::mem::take(&mut line);
                let mut data = std::str::from_utf8(&frame)?.trim();
                if data.is_empty() {
                    continue;
                }
                if !native {
                    if [":", "event:", "id:", "retry:"]
                        .iter()
                        .any(|prefix| data.starts_with(prefix))
                    {
                        continue;
                    }
                    data = data
                        .strip_prefix("data:")
                        .context("Expected SSE data")?
                        .trim();
                    if data == "[DONE]" {
                        return Ok(None);
                    }
                }
                let v: Value = serde_json::from_str(data).context("Invalid stream")?;
                if let Some(error) = v.get("error").filter(|e| !e.is_null()) {
                    bail!("{error}")
                }
                let content = if native {
                    &v["message"]["content"]
                } else {
                    &v["choices"][0]["delta"]["content"]
                };
                if let Some(s) = content.as_str().filter(|s| !s.is_empty()) {
                    tx.send(Event::Delta(s.into()))
                        .map_err(|_| anyhow::anyhow!("Window closed"))?;
                }
                if native && v["done"] == true {
                    return Ok(v["eval_count"]
                        .as_u64()
                        .zip(v["eval_duration"].as_f64().filter(|n| *n > 0.))
                        .map(|(n, t)| (n, n as f64 * 1e9 / t)));
                }
            }
            ensure!(chunk.is_some(), "Disconnected before completion")
        }
    }
}
pub fn local_name(s: &str) -> bool {
    !s.is_empty() && !s.ends_with(":cloud") && !s.ends_with("-cloud")
}
impl InferenceProvider for Provider {
    async fn models(&self) -> Result<Vec<Model>> {
        let mut native = false;
        let entries = if self.kind == Backend::LmStudio
            && let Ok(v) = self.get("/api/v1/models").await
            && let Some(models) = v["models"].as_array()
        {
            native = true;
            models.clone()
        } else {
            self.catalog().await?
        };
        let mut rows = Vec::new();
        for m in entries {
            let key = if native {
                "key"
            } else if self.kind == Backend::Ollama {
                "name"
            } else {
                "id"
            };
            let id = m[key].as_str().context("Missing model name")?.to_owned();
            if !local_name(&id) || m["remote_host"].is_string() {
                continue;
            }
            let chat = m["type"] != "embedding"
                && m["type"] != "embeddings"
                && !id.starts_with("text-embedding-");
            let instances = m["loaded_instances"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x["id"].as_str().map(String::from))
                .collect();
            rows.push(Model {
                id,
                chat,
                native,
                instances,
                bytes: m["size_bytes"].as_u64().or_else(|| m["size"].as_u64()),
                description: serde_json::to_string_pretty(&m)?
                    .chars()
                    .take(16384)
                    .collect(),
            });
        }
        Ok(rows)
    }
    async fn generate(
        self,
        model: String,
        messages: Vec<Message>,
        tx: UnboundedSender<Event>,
        stop: oneshot::Receiver<()>,
    ) {
        let event = tokio::select! {biased;
        _=stop=>Event::Cancelled,
        result=self.stream(model,messages,&tx)=>Event::Finished(result.map_err(|e|format!("{e:#}")))
        };
        let _ = tx.send(event);
    }
}
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Load,
    Unload(String),
    Delete,
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };
    fn mock(kind: Backend, path: &'static str, body: &'static str) -> Provider {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let api = Provider::connect(kind, listener.local_addr().unwrap().port()).unwrap();
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut data = Vec::new();
            while !data.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                socket.read_exact(&mut byte).unwrap();
                data.push(byte[0]);
            }
            let header = String::from_utf8(data).unwrap().to_lowercase();
            assert!(header.starts_with(path));
            if let Some(n) = header
                .lines()
                .find_map(|s| s.strip_prefix("content-length: "))
            {
                let mut payload = vec![0; n.parse().unwrap()];
                socket.read_exact(&mut payload).unwrap();
                let json: Value = serde_json::from_slice(&payload).unwrap();
                if path.ends_with("chat") || path.ends_with("completions") {
                    assert_eq!(json["stream"], true);
                    assert_eq!(json["messages"][0]["content"], "hello");
                }
            }
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                body.len()
            )
            .unwrap();
            for part in body.as_bytes().chunks(3) {
                socket.write_all(part).unwrap();
            }
        });
        api
    }
    #[tokio::test]
    async fn protocols() {
        for kind in Backend::ALL {
            let native = kind == Backend::Ollama;
            let api = if kind == Backend::LmStudio {
                mock(
                    kind,
                    "get /api/v1/models",
                    r#"{"models":[{"key":"local","type":"llm"},{"key":"embed","type":"embedding"}]}"#,
                )
            } else if native {
                mock(kind, "get /api/tags", r#"{"models":[{"name":"local"}]}"#)
            } else {
                mock(kind, "get /v1/models", r#"{"data":[{"id":"local"}]}"#)
            };
            assert_eq!(api.models().await.unwrap()[0].id, "local");
            let valid = if native {
                r#"{"message":{"content":"hi ✓"}}
{"done":true,"eval_count":2,"eval_duration":1000000000}"#
            } else {
                ": ping\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"hi ✓\"}}]}\r\n\r\ndata: [DONE]\r\n"
            };
            for (body, ok) in [
                (valid, true),
                (
                    if native {
                        "{\"error\":\"missing\"}"
                    } else {
                        "data: {\"error\":{\"message\":\"failed\"}}\n"
                    },
                    false,
                ),
                (if native { "{}" } else { "data: {}\n" }, false),
                ("bad", false),
            ] {
                let api = mock(
                    kind,
                    if native {
                        "post /api/chat"
                    } else {
                        "post /v1/chat/completions"
                    },
                    body,
                );
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                let (_keep, stop) = oneshot::channel();
                api.generate(
                    "local".into(),
                    vec![Message {
                        role: "user".into(),
                        content: "hello".into(),
                    }],
                    tx,
                    stop,
                )
                .await;
                if ok {
                    assert!(matches!(rx.recv().await,Some(Event::Delta(s)) if s=="hi ✓"))
                }
                let Some(Event::Finished(r)) = rx.recv().await else {
                    panic!()
                };
                assert_eq!(r.is_ok(), ok);
                if native && ok {
                    assert_eq!(r.unwrap(), Some((2, 2.0)))
                }
            }
        }
    }
    #[test]
    fn capability_filter() {
        for kind in Backend::ALL {
            let mut api = Provider::connect(kind, 1).unwrap();
            api.tuning = Tuning {
                limit: Some(32),
                context: Some(4096),
                top_k: Some(12),
                json: true,
                ..Default::default()
            };
            let b = api.payload("m", &[]);
            if kind == Backend::Ollama {
                assert_eq!(b["options"]["num_ctx"], 4096);
                assert_eq!(b["options"]["num_predict"], 32)
            } else {
                assert_eq!(b["max_tokens"], 32);
                assert!(b.get("num_ctx").is_none());
                assert_eq!(b.get("top_k").is_some(), kind != Backend::Compatible);
                assert_eq!(
                    b.get("response_format").is_some(),
                    kind != Backend::Compatible
                )
            }
        }
    }
    #[tokio::test]
    async fn cancel_active() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let api = Provider::local(listener.local_addr().unwrap().port()).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (cancel, stop) = oneshot::channel();
        tokio::spawn(api.generate("test".into(), vec![], tx, stop));
        let _socket = tokio::time::timeout(
            Duration::from_secs(3),
            tokio::task::spawn_blocking(move || listener.accept().unwrap()),
        )
        .await
        .unwrap()
        .unwrap();
        cancel.send(()).unwrap();
        assert!(matches!(rx.recv().await, Some(Event::Cancelled)));
    }

    #[tokio::test]
    async fn lifecycle() {
        for (kind, path, action) in [
            (Backend::Ollama, "post /api/generate", Action::Load),
            (
                Backend::Ollama,
                "post /api/generate",
                Action::Unload(String::new()),
            ),
            (Backend::Ollama, "delete /api/delete", Action::Delete),
            (Backend::LmStudio, "post /api/v1/models/load", Action::Load),
            (
                Backend::LmStudio,
                "post /api/v1/models/unload",
                Action::Unload("instance".into()),
            ),
        ] {
            assert!(mock(kind, path, "{}").manage("x", action).await.is_ok())
        }
        let api = mock(
            Backend::LmStudio,
            "get /api/v1/models",
            r#"{"models":[{"key":"embed","type":"embedding","size_bytes":42,"loaded_instances":[{"id":"instance"}]}]}"#,
        );
        let rows = api.models().await.unwrap();
        assert!(!rows[0].chat);
        assert_eq!(rows[0].bytes, Some(42));
        assert_eq!(rows[0].instances, ["instance"]);
    }
}

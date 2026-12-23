use super::*;
use std::path::Path;
use workbench_providers::Action;
#[derive(Default)]
pub(super) struct Library {
    pub open: bool,
    pub downloads: crate::downloads::Downloads,
    query: String,
    confirm: Option<(Backend, u16, String)>,
    file: String,
    scan: Option<mpsc::Receiver<anyhow::Result<Vec<FileEntry>>>>,
    info: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct FileEntry {
    path: String,
    size: u64,
}
fn scan(path: &Path) -> anyhow::Result<Vec<FileEntry>> {
    anyhow::ensure!(
        path.is_absolute(),
        "Enter an absolute file or directory path"
    );
    let mut files = Vec::new();
    let mut pending = vec![path.to_owned()];
    let mut seen = 0;
    while let Some(p) = pending.pop() {
        seen += 1;
        anyhow::ensure!(seen <= 50000, "Select a smaller directory");
        let meta = p.symlink_metadata()?;
        if meta.is_symlink() {
            continue;
        }
        if meta.is_dir() {
            for entry in p.read_dir()? {
                let entry = entry?;
                pending.push(entry.path());
                anyhow::ensure!(pending.len() <= 50000, "Select a smaller directory")
            }
        } else if meta.is_file()
            && p.extension().is_some_and(|s| {
                s.eq_ignore_ascii_case("gguf") || s.eq_ignore_ascii_case("safetensors")
            })
        {
            files.push(FileEntry {
                path: p.display().to_string(),
                size: meta.len(),
            })
        }
    }
    anyhow::ensure!(!files.is_empty(), "No GGUF or SafeTensors files found");
    Ok(files)
}
fn size(n: u64) -> String {
    format!("{:.1} MiB", n as f64 / 1048576.)
}
impl App {
    pub(super) fn library_window(&mut self, ctx: &Context) {
        if let Some(result) = self.library.scan.as_ref().and_then(|r| r.try_recv().ok()) {
            self.library.scan = None;
            match result {
                Ok(files) => {
                    for f in files {
                        self.w.files.retain(|x| x.path != f.path);
                        self.w.files.push(f)
                    }
                    self.library.info = format!("{} indexed files", self.w.files.len())
                }
                Err(e) => self.library.info = e.to_string(),
            }
        }
        if let Some((path, size)) = self.library.downloads.tick() {
            self.w.files.retain(|f| f.path != path);
            self.w.files.push(FileEntry { path, size })
        }
        let mut open = self.library.open;
        let mut action = None;
        let current = self.w.active();
        let kind = self.w.backend;
        let idx = kind as usize;
        let idle = !self.checking
            && self.job.is_none()
            && !self.studio.active()
            && !self.desk.busy()
            && !self.runner.busy();
        Window::new("Model manager").open(&mut open).default_size([660., 520.]).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.strong(kind.label());
                if ui.add_enabled(idle, Button::new("Refresh")).clicked() {
                    self.refresh()
                }
                ui.add(TextEdit::singleline(&mut self.library.query).hint_text("Filter models…"));
            });
            if !self.connected {
                ui.weak("Offline • cached metadata only");
            }
            if !self.error.is_empty() {
                ui.colored_label(RED, &self.error);
            }
            let rows = &self.w.catalog[idx];
            let bytes: u64 = rows.iter().filter_map(|m| m.bytes).fold(0, u64::saturating_add);
            ui.weak(format!(
                "{} models   •   Known weight sizes {}   •   Shared layers may overlap",
                rows.len(),
                size(bytes)
            ));
            ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.collapsing("Repository and download queue", |ui| self.library.downloads.ui(ui));
                let q = self.library.query.to_lowercase();
                for m in rows.iter().filter(|m| m.id.to_lowercase().contains(&q)) {
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(&m.id);
                        ui.weak(if m.chat { "Chat candidate" } else { "Embedding" });
                        if let Some(n) = m.bytes {
                            ui.monospace(size(n))
                                .on_hover_text("Approximate weight memory at stored precision. Context and runtime overhead are additional.");
                        }
                        if m.native {
                            ui.label(format!("{} loaded", m.instances.len()));
                        }
                    });
                    ui.add_enabled_ui(idle && self.connected, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            if m.chat
                                && let Some(i) = current
                                && ui.button("Select for chat").clicked()
                            {
                                self.w.chats[i].model = m.id.clone();
                            }
                            if kind == Backend::Ollama || m.native {
                                if ui.button("Load").clicked() {
                                    action = Some((m.id.clone(), Action::Load))
                                }
                                if kind == Backend::Ollama {
                                    if ui.button("Unload").clicked() {
                                        action = Some((m.id.clone(), Action::Unload(String::new())))
                                    }
                                    let key = (kind, self.w.port, m.id.clone());
                                    if self.library.confirm.as_ref() == Some(&key) {
                                        if ui.button(RichText::new("Confirm deletion from Ollama").color(RED)).clicked() {
                                            action = Some((m.id.clone(), Action::Delete));
                                            self.library.confirm = None
                                        }
                                        if ui.button("Cancel").clicked() {
                                            self.library.confirm = None
                                        }
                                    } else if ui.button("Delete…").clicked() {
                                        self.library.confirm = Some(key)
                                    }
                                }
                                for instance in &m.instances {
                                    if ui.button(format!("Unload {instance}")).clicked() {
                                        action = Some((m.id.clone(), Action::Unload(instance.clone())))
                                    }
                                }
                            }
                        });
                    });
                    ui.push_id(&m.id, |ui| {
                        ui.collapsing("Metadata", |ui| {
                            ui.monospace(&m.description);
                        });
                    });
                }
                ui.separator();
                ui.strong("Local files");
                ui.weak("Index a file or directory without copying weights. SafeTensors are inventory only.");
                ui.horizontal(|ui| {
                    ui.add(TextEdit::singleline(&mut self.library.file).desired_width(410.).hint_text("Absolute path"));
                    if ui.add_enabled(self.library.scan.is_none(), Button::new("Index")).clicked() {
                        let path = self.library.file.clone();
                        let (tx, rx) = mpsc::channel();
                        self.library.scan = Some(rx);
                        std::thread::spawn(move || {
                            let _ = tx.send(scan(Path::new(&path)));
                        });
                    }
                });
                ui.label(&self.library.info);
                let mut remove = None;
                for (i, f) in self.w.files.iter().enumerate().filter(|(_, f)| f.path.to_lowercase().contains(&q)) {
                    ui.label(&f.path);
                    ui.horizontal(|ui| {
                        ui.monospace(size(f.size));
                        if f.path.to_lowercase().ends_with(".gguf")
                            && ui
                                .add_enabled(self.controller.is_none() && idle, Button::new("Use for llama.cpp startup"))
                                .clicked()
                        {
                            self.w.profiles[Backend::LlamaCpp as usize].weights = f.path.clone();
                            self.library.info = "GGUF assigned. Select llama.cpp → Runtime to start.".into();
                        }
                        if ui.small_button("Remove from index").clicked() {
                            remove = Some(i)
                        }
                    });
                }
                if let Some(i) = remove {
                    self.w.files.remove(i);
                }
            });
        });
        self.library.open = open;
        if let Some((id, op)) = action {
            self.checking = true;
            self.error.clear();
            self.library.confirm = None;
            self.record(format!("{op:?} requested for {id}"));
            let tx = self.tx.clone();
            let port = self.w.port;
            tokio::spawn(async move {
                let r = async { Provider::connect(kind, port)?.manage(&id, op).await }.await;
                let _ = tx.send(Event::Managed(r.map_err(|e| format!("{e:#}"))));
            });
        }
    }
}
#[test]
fn index_without_copying() {
    let folder = std::env::temp_dir().join(format!("wb-files-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    for file in ["weights.GGUF", "weights.safetensors", "ignore.exe"] {
        std::fs::write(folder.join(file), b"test").unwrap()
    }
    let files = scan(&folder).unwrap();
    assert_eq!(files.len(), 2);
    assert!(files.iter().all(|f| f.size == 4));
    for file in ["weights.GGUF", "weights.safetensors", "ignore.exe"] {
        std::fs::remove_file(folder.join(file)).unwrap()
    }
    std::fs::remove_dir(folder).unwrap();
}

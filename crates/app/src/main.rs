#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
use eframe::egui::*;
use egui_dock::{DockArea, DockState, TabViewer};
use serde::{Deserialize, Serialize};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc as channel, oneshot};
use workbench_core::{Backend, Chat, Event};
use workbench_runtime::{Controller, Notice, Profile};
mod advanced;
mod downloads;
mod knowledge;
mod library;
mod management;
mod media;
use workbench_hardware::Sample;
use workbench_providers::{InferenceProvider, Provider};
use workbench_storage::Store;

const BLUE: Color32 = Color32::from_rgb(106, 176, 255);
const GREEN: Color32 = Color32::from_rgb(99, 205, 158);
const RED: Color32 = Color32::from_rgb(255, 144, 122);
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Workspace {
    extra: advanced::Session,
    collection: i64,
    knowledge_open: bool,
    embedding: workbench_knowledge::Settings,
    media: media::Media,
    files: Vec<library::FileEntry>,
    catalog: [Vec<workbench_core::Model>; 4],
    backend: Backend,
    ports: [u16; 4],
    profiles: [Profile; 4],
    chats: Vec<Chat>,
    #[serde(with = "layout")]
    dock: DockState<usize>,
    port: u16,
    sidebar: bool,
    inspector: bool,
    logs: bool,
}
impl Default for Workspace {
    fn default() -> Self {
        Self {
            extra: Default::default(),
            collection: 1,
            knowledge_open: false,
            embedding: Default::default(),
            media: Default::default(),
            files: vec![],
            catalog: Default::default(),
            backend: Backend::Ollama,
            ports: [11434, 8080, 1234, 8000],
            profiles: Default::default(),
            chats: vec![Chat::default()],
            dock: DockState::new(vec![0]),
            port: 11434,
            sidebar: true,
            inspector: true,
            logs: true,
        }
    }
}
impl Workspace {
    fn restore(db: &Store) -> anyhow::Result<Self> {
        let mut w: Self = db
            .read()?
            .map(|s| serde_json::from_str(&s))
            .transpose()?
            .unwrap_or_default();
        w.media.restore();
        for c in &mut w.chats {
            if c.state == "Streaming" {
                c.state = "Interrupted".into()
            }
        }
        Ok(w)
    }
    fn open(&mut self, i: usize) {
        if let Some((s, n, t)) = self.dock.find_tab(&i) {
            self.dock.set_active_tab((s, n, t));
            self.dock.set_focused_node_and_surface((s, n));
        } else {
            self.dock.push_to_focused_leaf(i)
        }
    }
    fn new_chat(&mut self, model: String) {
        let i = self.chats.len();
        self.chats.push(Chat {
            model,
            ..Default::default()
        });
        self.open(i)
    }
    fn split_chat(&mut self, source: usize, chat: Chat) -> usize {
        let index = self.chats.len();
        self.chats.push(chat);
        if let Some((surface, node, _)) = self.dock.find_tab(&source) {
            self.dock[surface].split_right(node, 0.5, vec![index]);
        } else {
            self.open(index)
        }
        index
    }
    fn active(&mut self) -> Option<usize> {
        self.dock
            .find_active_focused()
            .map(|(_, i)| *i)
            .or_else(|| self.dock.iter_all_tabs().next().map(|(_, i)| *i))
    }
}

struct App {
    runner: advanced::Runner,
    desk: knowledge::Desk,
    knowledge_db: std::path::PathBuf,
    studio: media::Studio,
    compare: String,
    pending: Option<(usize, Chat)>,
    version: String,
    library: library::Library,
    manager: bool,
    controller: Option<Controller>,
    process: String,
    retry: Option<Instant>,
    w: Workspace,
    models: Vec<String>,
    connected: bool,
    checking: bool,
    error: String,
    filter: String,
    log: Vec<String>,
    job: Option<(usize, Option<oneshot::Sender<()>>)>,
    tx: channel::UnboundedSender<Event>,
    rx: channel::UnboundedReceiver<Event>,
    hardware: mpsc::Receiver<Sample>,
    sample: Option<Sample>,
    last: Instant,
    writer: Option<mpsc::Sender<String>>,
    worker: Option<std::thread::JoinHandle<()>>,
    errors: mpsc::Receiver<String>,
    storage_error: String,
}
impl App {
    fn new(db: Store, w: Workspace) -> Self {
        let (tx, rx) = channel::unbounded_channel();
        let (writer, input) = mpsc::channel::<String>();
        let (err, errors) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut previous = String::new();
            for json in input {
                if json != previous {
                    match db.save(&json) {
                        Ok(()) => {
                            previous = json;
                            let _ = err.send(String::new());
                        }
                        Err(e) => {
                            let _ = err.send(e.to_string());
                        }
                    }
                }
            }
        });
        let mut app = Self {
            runner: Default::default(),
            desk: Default::default(),
            knowledge_db: Default::default(),
            studio: media::Studio::new(std::path::PathBuf::new()),
            compare: String::new(),
            pending: None,
            version: String::new(),
            library: Default::default(),
            manager: false,
            controller: None,
            process: String::new(),
            retry: None,
            w,
            tx,
            rx,
            checking: false,
            connected: false,
            error: String::new(),
            models: vec![],
            filter: String::new(),
            log: vec![],
            job: None,
            hardware: workbench_hardware::monitor(),
            sample: None,
            last: Instant::now(),
            writer: Some(writer),
            worker: Some(worker),
            errors,
            storage_error: String::new(),
        };
        app.refresh();
        app
    }
    fn persist(&mut self) {
        self.last = Instant::now();
        match serde_json::to_string(&self.w) {
            Ok(s) => {
                if self.writer.as_ref().unwrap().send(s).is_err() {
                    self.storage_error = "Storage worker stopped".into()
                }
            }
            Err(e) => self.storage_error = e.to_string(),
        }
    }
    fn record(&mut self, s: String) {
        tracing::info!("{}", s);
        if self.log.len() >= 200 {
            self.log.remove(0);
        }
        self.log.push(s)
    }
    fn refresh(&mut self) {
        if self.checking || self.job.is_some() {
            return;
        }
        self.version.clear();
        self.checking = true;
        self.connected = false;
        self.models.clear();
        self.error.clear();
        let tx = self.tx.clone();
        let port = self.w.port;
        let kind = self.w.backend;
        self.record(format!(
            "Connecting to {} at 127.0.0.1:{port}",
            kind.label()
        ));
        tokio::spawn(async move {
            let result = async { Provider::connect(kind, port)?.models().await }.await;

            let _ = tx.send(Event::Models(result.map_err(|e| format!("{e:#}"))));
        });
    }
    fn compare(&mut self, i: usize) {
        let mut copy = self.w.chats[i].clone();
        copy.model = self.compare.clone();
        self.send(i);
        if self.job.is_some() {
            self.pending = Some((i, copy))
        }
    }
    fn send(&mut self, i: usize) {
        let c = &mut self.w.chats[i];
        if self.checking
            || self.studio.active()
            || self.desk.busy()
            || self.runner.busy()
            || self.job.is_some()
            || c.draft.trim().is_empty()
            || !self.models.contains(&c.model)
        {
            return;
        }
        let mut api = match Provider::connect(self.w.backend, self.w.port) {
            Ok(a) => a,
            Err(e) => {
                self.error = e.to_string();
                return;
            }
        };
        api.tuning = c.tuning.clone();
        let model = c.model.clone();
        let history = c.start();
        let collection = c.collection;
        let (cancel, stop) = oneshot::channel();
        self.job = Some((i, Some(cancel)));
        self.error.clear();
        self.record(format!("Generating with {model}"));
        if let Some(collection) = collection {
            let retrieval = workbench_knowledge::rag::Retrieval {
                db: self.knowledge_db.clone(),
                collection,
                settings: self.w.embedding.clone(),
            };
            tokio::spawn(workbench_knowledge::rag::generate(
                api,
                model,
                history,
                retrieval,
                self.tx.clone(),
                stop,
            ));
        } else {
            tokio::spawn(api.generate(model, history, self.tx.clone(), stop));
        }
        self.persist()
    }
    fn poll(&mut self) {
        while let Ok(s) = self.hardware.try_recv() {
            self.sample = Some(s)
        }
        while let Ok(s) = self.errors.try_recv() {
            self.storage_error = s
        }
        for _ in 0..512 {
            let Ok(event) = self.rx.try_recv() else { break };
            match event {
                Event::Models(Ok(names)) => {
                    self.connected = true;
                    self.models = names
                        .iter()
                        .filter(|m| m.chat)
                        .map(|m| m.id.clone())
                        .collect();
                    self.w.catalog[self.w.backend as usize] = names;
                    self.checking = false;
                    self.record(format!(
                        "Connected   •   {} local model names",
                        self.models.len()
                    ));
                    if let Some(name) = self.models.first() {
                        for c in &mut self.w.chats {
                            if c.model.is_empty()
                                || (c.messages.is_empty() && !self.models.contains(&c.model))
                            {
                                c.model = name.clone()
                            }
                        }
                    }
                }
                Event::Version(kind, port, version) => {
                    if kind == self.w.backend && port == self.w.port {
                        self.version = version
                    }
                }
                Event::Managed(result) => {
                    self.checking = false;
                    match result {
                        Ok(s) => {
                            self.record(s);
                            self.refresh()
                        }
                        Err(e) => {
                            self.error = e.clone();
                            self.record(e)
                        }
                    }
                }
                Event::Models(Err(e)) => {
                    self.checking = false;
                    self.error = e.clone();
                    self.record(e)
                }
                Event::Evidence(sources) => {
                    if let Some((i, _)) = &self.job {
                        let c = &mut self.w.chats[*i];
                        c.evidence.insert(c.messages.len() - 1, sources);
                    }
                }
                Event::Delta(s) => {
                    if let Some((i, _)) = &self.job {
                        self.w.chats[*i]
                            .messages
                            .last_mut()
                            .unwrap()
                            .content
                            .push_str(&s)
                    }
                }
                terminal => {
                    if let Some((i, _)) = self.job.take() {
                        let proceed = matches!(terminal, Event::Finished(Ok(_)));
                        let state = match terminal {
                            Event::Cancelled => "Stopped".into(),
                            Event::Finished(Ok(Some((n, s)))) => {
                                format!("{n} tokens   •   {s:.1} tok/s")
                            }
                            Event::Finished(Ok(None)) => "Complete".into(),
                            Event::Finished(Err(e)) => {
                                self.error = e.clone();
                                format!("Failed   {e}")
                            }
                            _ => unreachable!(),
                        };
                        self.w.chats[i].state = state.clone();
                        self.record(state);
                        if let Some((source, copy)) = self.pending.take()
                            && proceed
                        {
                            let second = self.w.split_chat(source, copy);
                            self.send(second);
                        }
                        self.persist()
                    }
                }
            }
        }
    }
}
impl Drop for App {
    fn drop(&mut self) {
        self.job.take();
        self.persist();
        self.writer.take();
        let _ = self.worker.take().unwrap().join();
        while let Ok(s) = self.errors.try_recv() {
            self.storage_error = s
        }
        if !self.storage_error.is_empty() {
            tracing::error!("{}", self.storage_error)
        }
    }
}

struct Tabs<'a> {
    chats: &'a mut [Chat],
    models: &'a [String],
    busy: bool,
    submit: Option<usize>,
    hint: &'a str,
}
impl TabViewer for Tabs<'_> {
    type Tab = usize;
    fn title(&mut self, i: &mut usize) -> WidgetText {
        format!("{}   {}", *i + 1, self.chats[*i].title()).into()
    }
    fn id(&mut self, i: &mut usize) -> Id {
        Id::new(("chat", *i))
    }
    fn scroll_bars(&self, _: &usize) -> [bool; 2] {
        [false, false]
    }
    fn ui(&mut self, ui: &mut Ui, i: &mut usize) {
        let c = &mut self.chats[*i];
        ui.add_space(6.);
        ui.vertical_centered(|ui| {
            ui.set_width((ui.available_width() - 24.).max(60.));
            ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                ui.horizontal(|ui| {
                    let ready =
                        !self.busy && self.models.contains(&c.model) && !c.draft.trim().is_empty();
                    if ui
                        .add_enabled(
                            ready,
                            Button::new(" Send   Ctrl+Enter ").fill(Color32::from_rgb(38, 97, 170)),
                        )
                        .clicked()
                    {
                        self.submit = Some(*i)
                    }
                    ui.weak(if self.busy {
                        "Generation in progress"
                    } else if !self.models.contains(&c.model) {
                        self.hint
                    } else {
                        &c.model
                    });
                });
                let edit = ui.add(
                    TextEdit::multiline(&mut c.draft)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY)
                        .hint_text("Write a message…")
                        .return_key(KeyboardShortcut::new(Modifiers::NONE, Key::Enter)),
                );
                if edit.has_focus()
                    && ui.input_mut(|x| x.consume_key(Modifiers::COMMAND, Key::Enter))
                {
                    self.submit = Some(*i)
                }
                ui.separator();
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ScrollArea::vertical()
                        .stick_to_bottom(true)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if c.messages.is_empty() {
                                ui.add_space(16.);
                                ui.strong("New conversation");
                                ui.add_space(4.);
                                ui.weak(if self.models.contains(&c.model) {
                                    "Enter your first message below."
                                } else {
                                    self.hint
                                });
                            }
                            for (index, m) in c.messages.iter().enumerate() {
                                let user = m.role == "user";
                                ui.add_space(8.);
                                ui.horizontal(|ui| {
                                    ui.colored_label(
                                        if user { BLUE } else { GREEN },
                                        if user { "YOU" } else { "ASSISTANT" },
                                    );
                                    if ui.small_button("Copy").clicked() {
                                        ui.ctx().copy_text(m.content.clone())
                                    }
                                });
                                ui.add(Label::new(&m.content).wrap().selectable(true));
                                if let Some(sources) = c.evidence.get(&index) {
                                    if !self.busy
                                        && let Some(warning) =
                                            workbench_knowledge::rag::citation_warning(
                                                &m.content,
                                                sources.len(),
                                            )
                                    {
                                        ui.colored_label(Color32::YELLOW, warning);
                                    }
                                    ui.push_id(index, |ui| {
                                        ui.collapsing(
                                            format!("Retrieved sources ({})", sources.len()),
                                            |ui| {
                                                if ui
                                                    .small_button("Copy answer with sources")
                                                    .clicked()
                                                {
                                                    let mut text = m.content.clone();
                                                    for (n, source) in sources.iter().enumerate() {
                                                        text.push_str(&format!(
                                                            "\n\n[S{}] {}\n{}",
                                                            n + 1,
                                                            source.label(),
                                                            source.text
                                                        ));
                                                    }
                                                    ui.ctx().copy_text(text);
                                                }
                                                for (n, source) in sources.iter().enumerate() {
                                                    ui.colored_label(
                                                        BLUE,
                                                        format!(
                                                            "[S{}] {}   {:.3}",
                                                            n + 1,
                                                            source.label(),
                                                            source.score
                                                        ),
                                                    )
                                                    .on_hover_text(&source.path);
                                                    ui.add(
                                                        Label::new(&source.text)
                                                            .wrap()
                                                            .selectable(true),
                                                    );
                                                    ui.separator();
                                                }
                                            },
                                        );
                                    });
                                }
                                ui.add_space(6.);
                                ui.separator();
                            }
                            ui.weak(&c.state);
                        });
                });
            });
        });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.poll();
        self.runtime_poll();
        self.advanced_poll();
        self.knowledge_poll();
        self.media_poll(ctx);
        self.runtime_window(ctx);
        self.library_window(ctx);
        ctx.request_repaint_after(Duration::from_millis(
            if self.job.is_some()
                || self.checking
                || self.desk.busy()
                || self.runner.busy()
                || self.studio.active()
            {
                30
            } else {
                500
            },
        ));
        let current = self.w.active();
        let model = current
            .map(|i| self.w.chats[i].model.clone())
            .or_else(|| self.models.first().cloned())
            .unwrap_or_default();
        let idle = self.job.is_none()
            && !self.checking
            && !self.studio.active()
            && !self.desk.busy()
            && !self.runner.busy();
        let status = if self.checking {
            "Connecting…"
        } else if self.connected {
            "Connected"
        } else {
            "Disconnected"
        };
        TopBottomPanel::top("menu").show(ctx, |ui| {
            MenuBar::new().ui(ui, |ui| {
                if ui
                    .selectable_label(
                        self.w.extra.page.is_none() && !self.w.knowledge_open && !self.w.media.open,
                        "Chat",
                    )
                    .clicked()
                {
                    self.w.extra.page = None;
                    self.w.knowledge_open = false;
                    self.w.media.open = false;
                }
                if ui.selectable_label(self.w.media.open, "Images").clicked() {
                    self.w.extra.page = None;
                    self.w.knowledge_open = false;
                    self.w.media.open = true;
                }
                if ui
                    .selectable_label(self.w.knowledge_open, "Knowledge")
                    .clicked()
                {
                    self.w.extra.page = None;
                    self.w.knowledge_open = true;
                    self.w.media.open = false;
                }
                for page in advanced::Page::ALL {
                    if ui
                        .selectable_label(self.w.extra.page == Some(page), format!("{page:?}"))
                        .clicked()
                    {
                        self.w.extra.page = Some(page);
                        self.w.knowledge_open = false;
                        self.w.media.open = false;
                    }
                }
                ui.separator();
                ui.menu_button("File", |ui| {
                    if ui.button("New chat").clicked() {
                        self.w.extra.page = None;
                        self.w.knowledge_open = false;
                        self.w.media.open = false;
                        self.w.new_chat(
                            self.models
                                .iter()
                                .find(|m| **m == model)
                                .or_else(|| self.models.first())
                                .cloned()
                                .unwrap_or_default(),
                        );
                        ui.close()
                    }
                    if ui.button("Exit").clicked() {
                        ctx.send_viewport_cmd(ViewportCommand::Close)
                    }
                });
                ui.menu_button("Edit", |ui| {
                    if let Some(i) = current {
                        if ui.button("Clear draft").clicked() {
                            self.w.chats[i].draft.clear();
                            ui.close()
                        }
                        if ui.button("Copy transcript").clicked() {
                            ctx.copy_text(
                                self.w.chats[i]
                                    .messages
                                    .iter()
                                    .map(|m| format!("{}\n{}", m.role, m.content))
                                    .collect::<Vec<_>>()
                                    .join("\n\n"),
                            );
                            ui.close()
                        }
                    }
                });
                ui.menu_button("View", |ui| {
                    ui.checkbox(&mut self.w.sidebar, "History");
                    ui.checkbox(&mut self.w.inspector, "Inspector");
                    ui.checkbox(&mut self.w.logs, "Logs");
                });
                ui.menu_button("Models", |ui| {
                    if ui.button("Model manager…").clicked() {
                        self.library.open = true;
                        ui.close()
                    }
                    if ui
                        .add_enabled(idle, Button::new("Refresh installed models"))
                        .clicked()
                    {
                        self.refresh();
                        ui.close()
                    }
                    ui.separator();
                    for m in &self.models {
                        ui.monospace(m);
                    }
                });
                ui.menu_button("Tools", |ui| {
                    if ui.button("Runtime manager").clicked() {
                        self.manager = true;
                        ui.close()
                    }
                    ui.checkbox(&mut self.w.logs, "Application log");
                    if ui.button("Image workspace").clicked() {
                        self.w.extra.page = None;
                        self.w.knowledge_open = false;
                        self.w.media.open = true;
                        ui.close()
                    }
                });
                ui.menu_button("Window", |ui| {
                    if ui.button("Reset layout").clicked() {
                        self.w.dock = DockState::new(vec![current.unwrap_or(0)]);
                        self.w.sidebar = true;
                        self.w.inspector = true;
                        self.w.logs = true;
                        ui.close()
                    }
                });
                ui.menu_button("Help", |ui| {
                    ui.label("Local AI Workbench  0.5");
                    ui.label(
                        "Start the runtime locally and refresh. Drag a tab to an edge to split.",
                    );
                    ui.label(
                        "Inference uses loopback only. Restrict runtime network access separately.",
                    );
                });
            });
            ui.separator();
            if self.w.extra.page.is_some() {
                self.advanced_toolbar(ui)
            } else if self.w.knowledge_open {
                self.knowledge_toolbar(ui)
            } else if self.w.media.open {
                self.media_toolbar(ui)
            } else {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("☰").on_hover_text("Toggle history").clicked() {
                        self.w.sidebar = !self.w.sidebar
                    }
                    let mut kind = self.w.backend;
                    ui.add_enabled_ui(idle && self.controller.is_none(), |ui| {
                        ComboBox::from_id_salt("runtime")
                            .selected_text(kind.label())
                            .show_ui(ui, |ui| {
                                for k in Backend::ALL {
                                    ui.selectable_value(&mut kind, k, k.label());
                                }
                            });
                    });
                    if kind != self.w.backend {
                        self.switch(kind)
                    }
                    if ui.button("Runtime").clicked() {
                        self.manager = true
                    }
                    ui.colored_label(
                        if self.connected {
                            GREEN
                        } else {
                            Color32::LIGHT_GRAY
                        },
                        status,
                    );
                    if ui.add_enabled(idle, Button::new("Refresh")).clicked() {
                        self.refresh()
                    }
                    ui.separator();
                    if let Some(i) = current {
                        ui.add_enabled_ui(self.job.as_ref().is_none_or(|(j, _)| *j != i), |ui| {
                            ComboBox::from_id_salt("model")
                                .width(210.)
                                .selected_text(if model.is_empty() {
                                    "Select model"
                                } else {
                                    &model
                                })
                                .show_ui(ui, |ui| {
                                    for m in &self.models {
                                        ui.selectable_value(
                                            &mut self.w.chats[i].model,
                                            m.clone(),
                                            m,
                                        );
                                    }
                                });
                        });
                    }
                    if let Some((i, _)) = &self.job {
                        ui.spinner();
                        if ui.button(format!("Generating #{}", i + 1)).clicked() {
                            self.w.open(*i)
                        }
                        if ui.button(RichText::new("Stop").color(RED)).clicked()
                            && let Some(sender) = self.job.as_mut().unwrap().1.take()
                        {
                            self.pending = None;
                            let _ = sender.send(());
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.selectable_label(self.w.inspector, "Inspector").clicked() {
                            self.w.inspector = !self.w.inspector
                        }
                        if self.library.downloads.enabled {
                            ui.colored_label(Color32::YELLOW, "HF online");
                        } else {
                            ui.colored_label(GREEN, "Local only");
                        }
                    });
                });
            }
            ui.add_space(3.);
            if !self.storage_error.is_empty() {
                ui.colored_label(RED, format!("Save failed: {}", self.storage_error));
            }
            if self.w.extra.page.is_none()
                && !self.error.is_empty()
                && !self.w.media.open
                && !self.w.knowledge_open
            {
                ui.colored_label(RED, &self.error);
            }
        });
        TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                if self.w.media.open {
                    ui.monospace(format!("ComfyUI :{}", self.w.media.port()));
                } else {
                    ui.monospace(format!("{} :{}", self.w.backend.label(), self.w.port));
                }
                ui.separator();
                if let Some(s) = &self.sample {
                    ui.monospace(format!(
                        "CPU {:.0}%   RAM {:.1}/{:.1} GiB   {}",
                        s.cpu,
                        s.used,
                        s.total,
                        s.gpu.as_deref().unwrap_or("GPU / VRAM unavailable")
                    ));
                } else {
                    ui.weak("Sampling hardware…");
                }
                ui.separator();
                ui.label(format!(
                    "Tasks {}",
                    usize::from(self.job.is_some())
                        + self.w.media.outstanding()
                        + usize::from(self.desk.busy())
                        + usize::from(self.runner.busy())
                ));
                if self.studio.active()
                    && !self.w.media.open
                    && ui.button("Image queue active").clicked()
                {
                    self.w.extra.page = None;
                    self.w.knowledge_open = false;
                    self.w.media.open = true;
                }
            });
        });
        if self.w.logs {
            TopBottomPanel::bottom("logs")
                .resizable(true)
                .default_height(110.)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.strong("Application log");
                        if ui.small_button("Clear").clicked() {
                            self.log.clear()
                        }
                    });
                    ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
                        for line in &self.log {
                            ui.monospace(line);
                        }
                    });
                });
        }
        if self.w.extra.page.is_some() {
            self.advanced_workspace(ctx, &model);
            if self.last.elapsed() > Duration::from_secs(2) {
                self.persist()
            }
            return;
        }
        if self.w.knowledge_open {
            self.knowledge_workspace(ctx, &model);
            if self.last.elapsed() > Duration::from_secs(2) {
                self.persist()
            }
            return;
        }
        if self.w.media.open {
            self.media_workspace(ctx);
            if self.last.elapsed() > Duration::from_secs(2) {
                self.persist()
            }
            return;
        }
        if self.w.sidebar {
            SidePanel::left("history")
                .default_width(223.)
                .show(ctx, |ui| {
                    ui.add_space(8.);
                    if ui
                        .add_sized([ui.available_width(), 26.], Button::new("+   New chat"))
                        .clicked()
                    {
                        self.w.new_chat(
                            self.models
                                .iter()
                                .find(|m| **m == model)
                                .or_else(|| self.models.first())
                                .cloned()
                                .unwrap_or_default(),
                        )
                    }
                    ui.add_space(8.);
                    if ui.button("Model manager…").clicked() {
                        self.library.open = true
                    }
                    ui.strong("Conversations");
                    ui.add(TextEdit::singleline(&mut self.filter).hint_text("Search messages"));
                    ui.separator();
                    ScrollArea::vertical().show(ui, |ui| {
                        let q = self.filter.to_lowercase();
                        for i in (0..self.w.chats.len()).rev() {
                            let c = &self.w.chats[i];
                            if !q.is_empty()
                                && !c
                                    .messages
                                    .iter()
                                    .any(|m| m.content.to_lowercase().contains(&q))
                            {
                                continue;
                            }
                            if ui
                                .add(
                                    Button::selectable(
                                        current == Some(i),
                                        format!("{}   {}", i + 1, c.title()),
                                    )
                                    .truncate(),
                                )
                                .clicked()
                            {
                                self.w.open(i)
                            }
                        }
                    });
                });
        }
        if self.w.inspector {
            SidePanel::right("config").default_width(255.).show(ctx, |ui| {
                ScrollArea::vertical().show(ui, |ui| {
                    ui.add_space(8.);
                    ui.strong("Runtime");
                    ui.separator();
                    ui.monospace(format!("{} :{}", self.w.backend.label(), self.w.port));
                    if ui.button("Manage runtime…").clicked() {
                        self.manager = true
                    }
                    if let Some(i) = current {
                        let c = &mut self.w.chats[i];
                        ui.add_space(10.);
                        ui.strong("Conversation");
                        ui.separator();
                        ui.label("System prompt");
                        ui.add(TextEdit::multiline(&mut c.system).desired_rows(4).hint_text("Optional instructions"));
                        knowledge::selector(ui, c, &self.desk.collections);
                        management::parameters(ui, self.w.backend, &mut c.tuning);
                        ui.monospace(format!("Messages   {}", c.messages.len()));
                        ui.weak(&c.state);
                        if self.models.len() > 1 {
                            ui.separator();
                            ui.strong("Compare draft");
                            ComboBox::from_id_salt("compare")
                                .selected_text(if self.compare.is_empty() { "Second model" } else { &self.compare })
                                .show_ui(ui, |ui| {
                                    for name in &self.models {
                                        if *name != c.model {
                                            ui.selectable_value(&mut self.compare, name.clone(), name);
                                        }
                                    }
                                });
                            let ready = idle
                                && self.models.contains(&c.model)
                                && self.models.contains(&self.compare)
                                && self.compare != c.model
                                && !c.draft.trim().is_empty();
                            if ui
                                .add_enabled(ready, Button::new("Send to both"))
                                .on_hover_text("Run sequentially with identical history and settings, then split the workspace")
                                .clicked()
                            {
                                self.compare(i)
                            }
                        }
                    }
                });
            });
        }
        CentralPanel::default().show(ctx, |ui| {
            if self.w.dock.iter_all_tabs().next().is_none() {
                if ui.button("+ New chat").clicked() {
                    self.w.new_chat(model)
                }
                return;
            }
            let mut tabs = Tabs {
                chats: &mut self.w.chats,
                models: &self.models,
                busy: self.job.is_some()
                    || self.checking
                    || self.studio.active()
                    || self.desk.busy()
                    || self.runner.busy(),
                submit: None,
                hint: if !self.connected {
                    "Start the runtime and click Refresh."
                } else if self.models.is_empty() {
                    "Install a chat model and refresh."
                } else {
                    "Select an installed model."
                },
            };
            DockArea::new(&mut self.w.dock)
                .style(egui_dock::Style::from_egui(ui.style()))
                .show_inside(ui, &mut tabs);
            if let Some(i) = tabs.submit {
                self.send(i)
            }
        });
        if self.last.elapsed() > Duration::from_secs(2) {
            self.persist()
        }
    }
}
fn main() -> anyhow::Result<()> {
    let result = launch();
    #[cfg(all(windows, not(debug_assertions)))]
    if let Err(ref err) = result {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let title: Vec<u16> = "Local AI Workbench".encode_utf16().chain([0]).collect();
        let message: Vec<u16> = format!("{err:#}").encode_utf16().chain([0]).collect();
        // SAFETY: both UTF-16 buffers are NUL-terminated and live through this synchronous call.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                message.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }
    result
}
#[tokio::main]
async fn launch() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .init();
    let dirs = directories::ProjectDirs::from("org", "LocalAI", "Workbench")
        .ok_or_else(|| anyhow::anyhow!("No local data folder"))?;
    let dir = std::env::var_os("WORKBENCH_DATA_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| dirs.data_local_dir().to_owned());
    anyhow::ensure!(dir.is_absolute(), "Data directory must be absolute");
    std::fs::create_dir_all(&dir)?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("workbench.lock"))?;
    lock.try_lock().map_err(|e| {
        anyhow::anyhow!(
            "Cannot lock workbench profile. Close the other window or use WORKBENCH_DATA_DIR: {e}"
        )
    })?;
    let path = dir.join("workbench.sqlite");
    tracing::info!("Database {}", path.display());
    let db = Store::open(&path)?;
    let w = Workspace::restore(&db)?;
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size([1280., 820.])
            .with_min_inner_size([880., 520.]),
        ..Default::default()
    };
    eframe::run_native(
        "Local AI Workbench",
        options,
        Box::new(move |cc| {
            let mut v = Visuals::dark();
            v.panel_fill = Color32::from_rgb(28, 31, 36);
            v.window_fill = v.panel_fill;
            v.extreme_bg_color = Color32::from_rgb(17, 20, 24);
            v.selection.bg_fill = Color32::from_rgb(35, 73, 114);
            for widget in [
                &mut v.widgets.inactive,
                &mut v.widgets.hovered,
                &mut v.widgets.active,
            ] {
                widget.corner_radius = CornerRadius::same(3)
            }
            cc.egui_ctx.set_visuals(v);
            let mut app = App::new(db, w);
            app.studio = media::Studio::new(dir.join("assets"));
            app.load_knowledge(dir.join("knowledge.sqlite"));
            app.runner.set_dir(dir.join("outputs"));
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn chat_reopens_after_stream() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for body in [
                r#"{"models":[{"name":"fixture"},{"name":"compare"}]}"#,
                r#"{"message":{"content":"first "}}
{"message":{"content":"second"},"done":true}
"#,
                r#"{"message":{"content":"alternative"},"done":true}"#,
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buffer = [0; 4096];
                let _ = stream.read(&mut buffer).unwrap();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
            }
        });
        let file = std::env::temp_dir().join(format!("wb-ui-{}-{port}.sqlite", std::process::id()));
        let mut a = App::new(
            Store::open(&file).unwrap(),
            Workspace {
                port,
                ..Default::default()
            },
        );
        for phase in 0..2 {
            let deadline = Instant::now() + Duration::from_secs(5);
            while a.checking || a.job.is_some() {
                assert!(Instant::now() < deadline);
                a.poll();
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            if phase == 0 {
                assert_eq!(a.w.chats[0].model, "fixture");
                a.w.chats[0].draft = "hello".into();
                a.compare = "compare".into();
                a.compare(0);
                a.w.new_chat("fixture".into());
            }
        }
        server.join().unwrap();
        drop(a);
        let mut restored = Workspace::restore(&Store::open(&file).unwrap()).unwrap();
        assert_eq!(restored.dock.iter_all_tabs().count(), 3);
        restored.open(0);
        assert_eq!(restored.active(), Some(0));
        assert_eq!(restored.chats[0].messages[1].content, "first second");
        assert_eq!(restored.port, port);
        assert!(restored.chats[1].messages.is_empty());
        assert_eq!(restored.chats[2].messages[1].content, "alternative");
        assert_eq!(restored.chats[2].messages[0], restored.chats[0].messages[0]);
        assert_eq!(restored.chats[2].model, "compare");
        std::fs::remove_file(file).unwrap();
    }
}

// Dock geometry includes infinite bounds, which JSON converts to null.
mod layout {
    use super::*;
    use serde::{Deserializer, Serializer};
    pub fn serialize<S: Serializer>(dock: &DockState<usize>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&ron::to_string(dock).map_err(serde::ser::Error::custom)?)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<DockState<usize>, D::Error> {
        let value = serde_json::Value::deserialize(d)?;
        let dock = match value {
            serde_json::Value::String(text) => ron::from_str(&text).ok(),
            other => serde_json::from_value(other).ok(),
        };
        Ok(dock.unwrap_or_else(|| {
            tracing::warn!("Resetting unreadable layout");
            DockState::new(vec![0])
        }))
    }
}

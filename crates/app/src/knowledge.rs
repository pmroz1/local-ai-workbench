use super::*;
use anyhow::Result;
use std::path::PathBuf;
use workbench_core::Source;
use workbench_knowledge::{Collection, Library, Settings};

enum Action {
    List,
    Create(String),
    Delete,
    Remove(i64),
    Import(PathBuf),
    Index,
    Clear,
    Search(String),
    Browse(i64, usize),
    Discover,
}
#[derive(Default)]
struct Output {
    selected: Option<i64>,
    message: String,
    hits: Vec<Source>,
    browse: Option<(i64, usize)>,
    models: Option<Vec<String>>,
}
enum Update {
    Progress(usize, usize),
    Done(Result<Vec<Collection>>, Result<Output>),
}
#[derive(Default)]
pub(super) struct Desk {
    pub collections: Vec<Collection>,
    rx: Option<mpsc::Receiver<Update>>,
    cancel: Option<oneshot::Sender<()>>,
    new_name: String,
    file: String,
    query: String,
    hits: Vec<Source>,
    browse: Option<(i64, usize)>,
    message: String,
    failed: bool,
    confirm: Option<Action>,
    models: Vec<String>,
    progress: Option<(usize, usize)>,
}
impl Desk {
    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }
    fn clear(&mut self) {
        self.hits.clear();
        self.browse = None;
        self.confirm = None;
        self.message.clear();
        self.failed = false
    }
    fn start(&mut self, path: PathBuf, id: i64, settings: Settings, action: Action) {
        if self.busy() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let (cancel, mut stop) = oneshot::channel();
        self.progress = None;
        self.clear();
        let cancellable = matches!(action, Action::Search(_) | Action::Index | Action::Discover);
        self.cancel = cancellable.then_some(cancel);
        self.message = "Working…".into();
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let mut db = match Library::open(&path) {
                Ok(db) => db,
                Err(e) => {
                    let _ = tx.send(Update::Done(Err(e), Ok(Output::default())));
                    return;
                }
            };
            let work = async {
                let mut out = Output::default();
                match action {
                    Action::List => {}
                    Action::Create(name) => {
                        out.selected = Some(db.create(&name)?);
                        out.message = "Collection created".into()
                    }
                    Action::Delete => {
                        db.remove_collection(id)?;
                        out.message = "Collection removed".into()
                    }
                    Action::Remove(doc) => {
                        db.remove_document(id, doc)?;
                        out.message = "Document removed from this collection".into()
                    }
                    Action::Import(file) => {
                        let count = db.import(id, &file)?;
                        out.message = format!("Imported {count} passages. Index to enable search.")
                    }
                    Action::Clear => {
                        db.clear_vectors(id)?;
                        out.message = "Embeddings cleared. Documents retained.".into()
                    }
                    Action::Browse(doc, offset) => {
                        out.hits = db.passages(id, doc, offset)?;
                        out.browse = Some((doc, offset));
                    }
                    Action::Index => {
                        let provider = settings.provider()?;
                        let n = db
                            .index(id, &settings, &provider, |i, n| {
                                let _ = tx.send(Update::Progress(i, n));
                            })
                            .await?;
                        out.message = format!("{n} new passages indexed");
                    }
                    Action::Search(q) => {
                        let provider = settings.provider()?;
                        out.hits = db.search(id, &settings, &provider, &q).await?;
                        out.message = format!("{} matches • cosine similarity", out.hits.len());
                    }
                    Action::Discover => {
                        let names: Vec<_> = Provider::connect(settings.kind, settings.port)?
                            .models()
                            .await?
                            .into_iter()
                            .map(|m| m.id)
                            .collect();
                        out.message =
                            format!("{} server models. Choose an embedding model.", names.len());
                        out.models = Some(names);
                    }
                }
                Ok(out)
            };
            let result = handle.block_on(async {
                tokio::select! {biased;
                _=&mut stop, if cancellable=>Err(anyhow::anyhow!("Cancelled. Indexing can resume from the last completed batch.")),
                result=work=>result,
                }
            });
            let _ = tx.send(Update::Done(db.collections(), result));
        });
    }
    fn poll(&mut self, selected: &mut i64) {
        while let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(Update::Progress(i, n)) => self.progress = Some((i, n)),
                Ok(Update::Done(list, result)) => {
                    self.rx = None;
                    self.cancel = None;
                    self.progress = None;
                    let result = list.and_then(|rows| {
                        self.collections = rows;
                        result
                    });
                    match result {
                        Ok(out) => {
                            if let Some(id) = out.selected {
                                *selected = id
                            }
                            self.message = out.message;
                            self.hits = out.hits;
                            self.browse = out.browse;
                            if let Some(names) = out.models {
                                self.models = names
                            }
                        }
                        Err(e) => {
                            self.failed = true;
                            self.message = format!("{e:#}")
                        }
                    }
                    if !self.collections.iter().any(|c| c.id == *selected) {
                        *selected = self.collections.first().map_or(1, |c| c.id)
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.rx = None;
                    self.cancel = None;
                    self.failed = true;
                    self.message = "Document worker ended unexpectedly. Refresh and retry.".into();
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
    }
}
pub fn selector(ui: &mut Ui, chat: &mut Chat, rows: &[Collection]) {
    ui.label("Retrieval collection");
    let name = chat
        .collection
        .map(|id| {
            rows.iter()
                .find(|c| c.id == id)
                .map_or("Missing collection", |c| c.name.as_str())
        })
        .unwrap_or("Off");
    ComboBox::from_id_salt("rag")
        .width(ui.available_width())
        .selected_text(name)
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut chat.collection, None, "Off");
            for row in rows {
                ui.selectable_value(&mut chat.collection, Some(row.id), &row.name);
            }
        });
    if chat.collection.is_some() {
        ui.weak("Retrieves sources on each turn.");
    }
}
impl App {
    pub(super) fn load_knowledge(&mut self, path: PathBuf) {
        self.knowledge_db = path.clone();
        self.desk.start(
            path,
            self.w.collection,
            self.w.embedding.clone(),
            Action::List,
        );
    }
    pub(super) fn knowledge_poll(&mut self) {
        self.desk.poll(&mut self.w.collection)
    }
    pub(super) fn knowledge_toolbar(&mut self, ui: &mut Ui) {
        let d = &mut self.desk;
        ui.horizontal_wrapped(|ui| {
            ui.strong("Knowledge");
            ui.separator();
            ui.monospace(self.w.embedding.key());
            if d.busy() {
                ui.spinner();
                if d.cancel.is_some()
                    && ui.button("Cancel").clicked()
                    && let Some(tx) = d.cancel.take()
                {
                    let _ = tx.send(());
                }
            }
            if let Some((i, n)) = d.progress {
                ui.add(
                    ProgressBar::new(i as f32 / n.max(1) as f32)
                        .desired_width(115.)
                        .text(format!("{i}/{n}")),
                );
            }
            if self.library.downloads.enabled {
                ui.colored_label(Color32::YELLOW, "HF online");
            } else {
                ui.colored_label(GREEN, "Local only");
            }
        });
    }
    pub(super) fn knowledge_workspace(&mut self, ctx: &Context, model: &str) {
        let d = &mut self.desk;
        let selected = &mut self.w.collection;
        let settings = &mut self.w.embedding;
        let busy = d.busy();
        let idle = !self.runner.busy()
            && !busy
            && self.job.is_none()
            && !self.studio.active()
            && !self.checking;
        let mut action = None;
        let mut ask = false;
        if !busy
            && let Some(path) =
                ctx.input(|i| i.raw.dropped_files.first().and_then(|f| f.path.clone()))
        {
            d.file = path.display().to_string();
            d.message = "Check the path and click Import to add this document".into();
            d.failed = false;
        }
        SidePanel::left("collections")
            .default_width(212.)
            .show(ctx, |ui| {
                ui.add_space(6.);
                ui.strong("Collections");
                ui.separator();
                ui.add_enabled_ui(!busy, |ui| {
                    ui.add(TextEdit::singleline(&mut d.new_name).hint_text("New collection"));
                    ui.horizontal(|ui| {
                        if ui.button("Create").clicked() {
                            action = Some(Action::Create(d.new_name.clone()));
                            d.new_name.clear()
                        }
                        if ui.button("Refresh").clicked() {
                            action = Some(Action::List)
                        }
                    });
                    ui.separator();
                    let mut changed = false;
                    ScrollArea::vertical().show(ui, |ui| {
                        for c in &d.collections {
                            if ui
                                .selectable_value(
                                    selected,
                                    c.id,
                                    format!("{}  ({})", c.name, c.docs.len()),
                                )
                                .changed()
                            {
                                changed = true
                            }
                        }
                        if d.collections.len() > 1 && ui.button("Remove collection…").clicked() {
                            d.confirm = Some(Action::Delete)
                        }
                    });
                    if changed {
                        d.clear()
                    }
                });
            });
        let c = d.collections.iter().find(|c| c.id == *selected);
        let (mut total, mut indexed) = (0, 0);
        if let Some(c) = c {
            for doc in &c.docs {
                total += doc.chunks;
                indexed += doc.indexed
            }
        }
        let before = settings.clone();
        SidePanel::right("embedding").default_width(265.).show(ctx, |ui| {
            ScrollArea::vertical().show(ui, |ui| {
                ui.add_space(6.);
                ui.strong("Local embeddings");
                ui.separator();
                ui.add_enabled_ui(!busy, |ui| {
                    ComboBox::from_id_salt("embedding backend")
                        .width(ui.available_width())
                        .selected_text(settings.kind.label())
                        .show_ui(ui, |ui| {
                            for k in Backend::ALL {
                                if ui.selectable_value(&mut settings.kind, k, k.label()).changed() {
                                    settings.port = if k == self.w.backend { self.w.port } else { self.w.ports[k as usize] };
                                    settings.model.clear();
                                }
                            }
                        });
                    ui.horizontal(|ui| {
                        ui.monospace("127.0.0.1");
                        ui.add(DragValue::new(&mut settings.port).range(1..=65535));
                    });
                    ui.label("Model ID");
                    ui.add(TextEdit::singleline(&mut settings.model).desired_width(f32::INFINITY));
                    if ui.add_enabled(idle, Button::new("List server models")).clicked() {
                        action = Some(Action::Discover)
                    }
                    if !d.models.is_empty() {
                        ComboBox::from_id_salt("embedding model")
                            .selected_text("Select embedding model")
                            .width(ui.available_width())
                            .show_ui(ui, |ui| {
                                for name in &d.models {
                                    ui.selectable_value(&mut settings.model, name.clone(), name);
                                }
                            });
                    }
                    ui.separator();
                    ui.strong("Collection index");
                    ui.label(format!("{indexed} / {total} passages"));
                    if let Some(row) = c
                        && !row.space.is_empty()
                    {
                        ui.weak(&row.space);
                        if row.space != settings.key()
                            && ui.button("Use indexed settings").clicked()
                            && let Some((host, model)) = row.space.split_once(" / ")
                            && let Some((label, port)) = host.rsplit_once(" :")
                            && let Some(kind) = Backend::ALL.iter().find(|k| k.label() == label)
                            && let Ok(port) = port.parse()
                        {
                            settings.kind = *kind;
                            settings.port = port;
                            settings.model = model.to_owned();
                        }
                    }
                    if ui
                        .add_enabled(
                            idle && total > indexed
                                && !settings.model.trim().is_empty()
                                && c.is_some_and(|row| row.space.is_empty() || row.space == settings.key()),
                            Button::new("Index remaining passages"),
                        )
                        .clicked()
                    {
                        action = Some(Action::Index)
                    }
                    if ui
                        .add_enabled(idle && c.is_some_and(|r| !r.space.is_empty()), Button::new("Clear embeddings…"))
                        .clicked()
                    {
                        d.confirm = Some(Action::Clear)
                    }
                    ui.separator();
                    ui.strong("Search and chat");
                    ui.add(Slider::new(&mut settings.limit, 1..=12).text("Results"));
                    ui.add(Slider::new(&mut settings.min_score, -1.0..=1.0).text("Min score"));
                    ui.weak("These settings apply to search and all chats with retrieval enabled.");
                    ui.separator();
                    ui.label("Chat model");
                    if !self.models.iter().any(|m| m == model) {
                        ui.weak("Connect a chat model in Chat to generate answers. Search only needs embeddings.");
                    }
                    ui.monospace(if model.is_empty() { "Select in Chat" } else { model });
                });
            });
        });
        if settings.kind != before.kind || settings.port != before.port {
            d.models.clear()
        }
        if *settings != before {
            d.hits.clear();
            d.browse = None;
        }
        let ready = idle
            && indexed > 0
            && indexed == total
            && c.is_some_and(|row| row.space == settings.key());
        CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.strong(c.map_or("Documents", |c| c.name.as_str()));
                if busy {
                    ui.spinner();
                }
            });
            ui.separator();
            ui.add_enabled_ui(!busy, |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        TextEdit::singleline(&mut d.file)
                            .desired_width((ui.available_width() - 90.).max(60.))
                            .hint_text("Drop a PDF or text file here, or paste its path"),
                    );
                    if ui.add_enabled(c.is_some() && !d.file.is_empty(), Button::new("Import")).clicked() {
                        action = Some(Action::Import(PathBuf::from(d.file.trim().trim_matches('"'))))
                    }
                });
                ui.weak("Reimport replaces the stored passages for this path. Original files stay unchanged.");
                ScrollArea::vertical().id_salt("documents").max_height(145.).show(ui, |ui| {
                    if let Some(row) = c {
                        for doc in &row.docs {
                            ui.horizontal(|ui| {
                                if ui.small_button("Read").clicked() {
                                    action = Some(Action::Browse(doc.id, 0))
                                }
                                if ui.small_button("Remove…").clicked() {
                                    d.confirm = Some(Action::Remove(doc.id))
                                }
                                ui.monospace(format!("{}/{}", doc.indexed, doc.chunks));
                                ui.add(Label::new(std::path::Path::new(&doc.path).file_name().unwrap_or_default().to_string_lossy()).truncate())
                                    .on_hover_text(&doc.path);
                            });
                        }
                    }
                });
                if let Some(confirm) = &d.confirm {
                    let label = match confirm {
                        Action::Delete => "Remove this collection and all its indexed data?",
                        Action::Clear => "Clear vectors for this collection?",
                        _ => "Remove the selected document and its embeddings?",
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(Color32::YELLOW, label);
                        if ui.button("Confirm").clicked() {
                            action = d.confirm.take()
                        }
                        if ui.button("Cancel").clicked() {
                            d.confirm = None
                        }
                    });
                }
                ui.separator();
                let edit = ui.add(
                    TextEdit::singleline(&mut d.query)
                        .desired_width(f32::INFINITY)
                        .hint_text("Search by meaning or ask a question"),
                );
                if edit.changed() {
                    d.message.clear();
                    d.hits.clear();
                    d.browse = None
                }
                let ready = ready && !d.query.trim().is_empty();
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(ready, Button::new("Search")).clicked() || (ready && edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))) {
                        action = Some(Action::Search(d.query.clone()))
                    }
                    if ui
                        .add_enabled(ready && self.models.iter().any(|m| m == model), Button::new("Ask in new chat"))
                        .on_hover_text("Retrieve passages, then send the question to the selected local chat model")
                        .clicked()
                    {
                        ask = true
                    }
                    if c.is_some_and(|r| !r.space.is_empty() && r.space != settings.key()) {
                        ui.colored_label(Color32::YELLOW, "Restore the indexed model or clear embeddings.");
                    }
                });
            });
            if !d.message.is_empty() {
                ui.colored_label(if d.failed { RED } else { BLUE }, &d.message);
            }
            if let Some((doc, offset)) = d.browse {
                ui.horizontal(|ui| {
                    if ui.add_enabled(!busy && offset > 0, Button::new("Previous")).clicked() {
                        action = Some(Action::Browse(doc, offset.saturating_sub(20)))
                    }
                    ui.label(format!("{}–{}", offset + 1, offset + d.hits.len()));
                    if ui
                        .add_enabled(
                            !busy && c.is_some_and(|r| r.docs.iter().any(|f| f.id == doc && f.chunks > offset + 20)),
                            Button::new("Next"),
                        )
                        .clicked()
                    {
                        action = Some(Action::Browse(doc, offset + 20))
                    }
                });
            }
            ScrollArea::vertical().id_salt(("passages", d.browse)).show(ui, |ui| {
                for (i, hit) in d.hits.iter().enumerate() {
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(BLUE, format!("[S{}] {}", i + 1, hit.label())).on_hover_text(&hit.path);
                        if d.browse.is_none() {
                            ui.monospace(format!("{:.3}", hit.score));
                        }
                        if ui.small_button("Copy excerpt").clicked() {
                            ctx.copy_text(hit.text.clone())
                        }
                        if ui.small_button("Copy path").clicked() {
                            ctx.copy_text(hit.path.clone())
                        }
                    });
                    ui.add(Label::new(&hit.text).wrap().selectable(true));
                }
            });
        });
        if let Some(action) = action {
            d.start(
                self.knowledge_db.clone(),
                *selected,
                settings.clone(),
                action,
            )
        }
        if ask {
            let collection = *selected;
            let question = d.query.clone();
            self.w.new_chat(model.to_string());
            let i = self.w.chats.len() - 1;
            self.w.chats[i].collection = Some(collection);
            self.w.chats[i].draft = question;
            self.w.knowledge_open = false;
            self.w.media.open = false;
            self.send(i)
        }
    }
}

#[cfg(test)]
mod tests;

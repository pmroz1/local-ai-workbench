use super::*;
use std::{collections::HashMap, path::PathBuf};
use tokio::sync::watch;
use workbench_generation::{
    self as generation, Catalog, Comfy, Draft, Limits, Mode, Outcome, Progress,
};
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
enum Stage {
    Queued,
    Running,
    Cancelled,
    Failed,
    Complete,
    Interrupted,
}
#[derive(Serialize, Deserialize)]
struct Job {
    draft: Draft,
    port: u16,
    stage: Stage,
    prompt: String,
    assets: Vec<String>,
    message: String,
    priority: u64,
    created: u64,
}
#[derive(Default, Serialize, Deserialize)]
struct Session {
    draft: Draft,
    selected: Option<(usize, usize)>,
}
#[derive(Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Media {
    pub open: bool,
    port: u16,
    sessions: Vec<Session>,
    tab: usize,
    jobs: Vec<Job>,
    limits: Limits,
    paused: bool,
}
impl Default for Media {
    fn default() -> Self {
        Self {
            open: false,
            port: 8188,
            sessions: vec![Session::default()],
            tab: 0,
            jobs: vec![],
            limits: Default::default(),
            paused: false,
        }
    }
}
impl Media {
    pub fn restore(&mut self) {
        if self.sessions.is_empty() {
            self.sessions.push(Session::default())
        }
        self.tab = self.tab.min(self.sessions.len() - 1);
        for j in &mut self.jobs {
            if j.stage == Stage::Running {
                j.stage = Stage::Interrupted;
                j.message = "Check ComfyUI before retrying".into()
            }
            if j.stage == Stage::Queued {
                self.paused = true
            }
        }
    }
    pub fn port(&self) -> u16 {
        self.port
    }
    fn enqueue(&mut self, draft: Draft, port: u16) -> anyhow::Result<usize> {
        draft.graph()?;
        let id = self.jobs.len();
        self.jobs.push(Job {
            draft,
            port,
            stage: Stage::Queued,
            prompt: String::new(),
            assets: vec![],
            message: String::new(),
            priority: 0,
            created: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs(),
        });
        self.sessions[self.tab].selected = Some((id, 0));
        Ok(id)
    }
    fn next(&self) -> Option<usize> {
        self.jobs
            .iter()
            .enumerate()
            .filter(|(_, j)| j.stage == Stage::Queued)
            .max_by_key(|(i, j)| (j.priority, std::cmp::Reverse(*i)))
            .map(|(i, _)| i)
    }
    fn promote(&mut self, i: usize) {
        self.jobs[i].priority = self
            .jobs
            .iter()
            .map(|j| j.priority)
            .max()
            .unwrap_or(0)
            .saturating_add(1)
    }
    pub fn outstanding(&self) -> usize {
        self.jobs
            .iter()
            .filter(|j| matches!(j.stage, Stage::Queued | Stage::Running))
            .count()
    }
}
struct Running {
    rx: watch::Receiver<Progress>,
    cancel: Option<oneshot::Sender<()>>,
    preview: Option<TextureHandle>,
    last_preview: Option<std::sync::Arc<Vec<u8>>>,
}
enum Update {
    Catalog(anyhow::Result<Catalog>),
    Import(anyhow::Result<String>),
    Uploaded(anyhow::Result<String>),
    Finish(usize, anyhow::Result<Outcome>),
    Picture(String, anyhow::Result<generation::RgbaImage>),
    Preview(usize, anyhow::Result<generation::RgbaImage>),
}
pub(super) struct Studio {
    dir: PathBuf,
    tx: channel::UnboundedSender<Update>,
    rx: channel::UnboundedReceiver<Update>,
    running: HashMap<usize, Running>,
    catalog: Catalog,
    online: bool,
    working: bool,
    notice: String,
    gate: String,
    path: String,
    upload: String,
    review: bool,
    images: HashMap<String, Option<TextureHandle>>,
    unreadable: std::collections::HashSet<String>,
    preview_busy: bool,
    metadata: bool,
}
impl Studio {
    pub fn new(dir: PathBuf) -> Self {
        let (tx, rx) = channel::unbounded_channel();
        Self {
            dir,
            tx,
            rx,
            running: HashMap::new(),
            catalog: Default::default(),
            online: false,
            working: false,
            notice: String::new(),
            gate: String::new(),
            path: String::new(),
            upload: String::new(),
            review: false,
            images: HashMap::new(),
            unreadable: Default::default(),
            preview_busy: false,
            metadata: false,
        }
    }
    pub fn active(&self) -> bool {
        !self.running.is_empty()
    }
    fn connect(&mut self, port: u16) {
        self.working = true;
        self.online = false;
        self.notice = "Reading ComfyUI nodes…".into();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let _ = tx.send(Update::Catalog(
                async { Comfy::local(port)?.discover().await }.await,
            ));
        });
    }
    fn cancel(&mut self, m: &mut Media, i: usize) {
        if let Some(r) = self.running.get_mut(&i) {
            if let Some(tx) = r.cancel.take() {
                let _ = tx.send(());
                m.jobs[i].message = "Cancelling…".into()
            }
        } else if m.jobs[i].stage == Stage::Queued {
            m.jobs[i].stage = Stage::Cancelled
        }
    }
    fn recover(&mut self, m: &mut Media, id: usize) {
        let j = &mut m.jobs[id];
        let port = j.port;
        let prompt = j.prompt.clone();
        let dir = self.dir.clone();
        let tx = self.tx.clone();
        j.stage = Stage::Running;
        j.message = "Retrieving saved outputs…".into();
        let (_, rx) = watch::channel(Progress {
            prompt: prompt.clone(),
            ..Default::default()
        });
        self.running.insert(
            id,
            Running {
                rx,
                cancel: None,
                preview: None,
                last_preview: None,
            },
        );
        tokio::spawn(async move {
            let result = async { Comfy::local(port)?.recover(&prompt, &dir).await }.await;
            let _ = tx.send(Update::Finish(id, result));
        });
    }
    fn dispatch(&mut self, m: &mut Media, id: usize) {
        let j = &mut m.jobs[id];
        let graph = match j.draft.graph() {
            Ok(g) => g,
            Err(e) => {
                j.stage = Stage::Failed;
                j.message = e.to_string();
                return;
            }
        };
        j.stage = Stage::Running;
        let port = j.port;
        let folder = self.dir.clone();
        let tx = self.tx.clone();
        let (cancel, stop) = oneshot::channel();
        let (changes, rx) = watch::channel(Progress::default());
        self.running.insert(
            id,
            Running {
                rx,
                cancel: Some(cancel),
                preview: None,
                last_preview: None,
            },
        );
        tokio::spawn(async move {
            let result =
                async { Comfy::local(port)?.run(graph, folder, changes, stop).await }.await;
            let _ = tx.send(Update::Finish(id, result));
        });
    }
    fn load(&mut self, name: &str, small: bool) -> Option<TextureHandle> {
        let key = format!("{small}:{name}");
        if self.unreadable.contains(&key) {
            return None;
        }
        if let Some(t) = self.images.get(&key) {
            return t.clone();
        }
        if !small {
            self.images.retain(|k, _| k.starts_with("true:"))
        }
        if self.images.values().filter(|img| img.is_none()).count() >= 3 {
            return None;
        }
        if self.images.len() > 72 {
            self.images.clear()
        }
        let dir = self.dir.clone();
        let name = name.to_owned();
        let tx = self.tx.clone();
        self.images.insert(key.clone(), None);
        tokio::task::spawn_blocking(move || {
            let r = (|| {
                let path = generation::asset(&dir, &name)?;
                generation::resized(
                    &generation::read_bounded(&path, 128 * 1024 * 1024)?,
                    if small { 160 } else { 2048 },
                )
            })();
            let _ = tx.send(Update::Picture(key, r));
        });
        None
    }
    fn texture(ctx: &Context, img: generation::RgbaImage) -> TextureHandle {
        ctx.load_texture(
            "image",
            ColorImage::from_rgba_unmultiplied(
                [img.width() as usize, img.height() as usize],
                img.as_raw(),
            ),
            TextureOptions::LINEAR,
        )
    }
}
impl App {
    pub(super) fn media_poll(&mut self, ctx: &Context) {
        let mut records = vec![];
        let s = &mut self.studio;
        let m = &mut self.w.media;
        for (&id, r) in &mut s.running {
            if r.rx.has_changed().unwrap_or(true) {
                let p = r.rx.borrow_and_update();
                if !p.prompt.is_empty() {
                    if m.jobs[id].prompt.is_empty() {
                        records.push(format!("ComfyUI prompt {} accepted", p.prompt));
                    }
                    m.jobs[id].prompt = p.prompt.clone()
                }
                if r.cancel.is_some() {
                    m.jobs[id].message = p.status.clone()
                }
            }
            if !s.preview_busy
                && let Some(data) = r.rx.borrow().preview.clone()
                && r.last_preview
                    .as_ref()
                    .is_none_or(|old| !std::sync::Arc::ptr_eq(old, &data))
            {
                r.last_preview = Some(data.clone());
                s.preview_busy = true;
                let tx = s.tx.clone();
                tokio::task::spawn_blocking(move || {
                    let _ = tx.send(Update::Preview(id, generation::resized(&data, 1024)));
                });
            }
        }
        while let Ok(event) = s.rx.try_recv() {
            match event {
                Update::Catalog(result) => {
                    s.working = false;
                    match result {
                        Ok(c) => {
                            s.online = true;
                            s.notice = format!("Connected • {} checkpoints", c.checkpoints.len());
                            s.catalog = c
                        }
                        Err(e) => s.notice = format!("{e:#}"),
                    }
                    records.push(s.notice.clone())
                }
                Update::Import(result) => {
                    s.working = false;
                    match result {
                        Ok(source) => {
                            m.sessions.push(Session {
                                draft: Draft {
                                    mode: Mode::Workflow,
                                    source,
                                    ..Default::default()
                                },
                                selected: None,
                            });
                            m.tab = m.sessions.len() - 1;
                            s.review = false;
                            s.notice = "Review the API workflow before queuing".into()
                        }
                        Err(e) => s.notice = format!("{e:#}"),
                    }
                }
                Update::Uploaded(result) => {
                    s.working = false;
                    match result {
                        Ok(name) => {
                            s.notice = format!("Uploaded {name} • select it under Input");
                            s.catalog.inputs.push(name)
                        }
                        Err(e) => s.notice = format!("{e:#}"),
                    }
                }
                Update::Finish(id, result) => {
                    if let Some(r) = s.running.remove(&id) {
                        m.jobs[id].prompt = r.rx.borrow().prompt.clone()
                    }
                    let pending = m.next().is_some();
                    let job = &mut m.jobs[id];
                    match result {
                        Ok(Outcome::Saved(files)) => {
                            job.message = format!("{} images", files.len());
                            job.assets = files;
                            job.stage = Stage::Complete
                        }
                        Ok(Outcome::Cancelled) => {
                            job.stage = Stage::Cancelled;
                            job.message = "Cancelled".into()
                        }
                        Err(e) => {
                            job.stage = Stage::Failed;
                            job.message = format!("{e:#}");
                            m.paused |= pending;
                        }
                    }
                    records.push(format!(
                        "Image #{} {:?} • {}",
                        id + 1,
                        job.stage,
                        job.message
                    ))
                }
                Update::Picture(key, result) => match result {
                    Ok(img) => {
                        if let Some(entry) = s.images.get_mut(&key) {
                            *entry = Some(Studio::texture(ctx, img))
                        }
                    }
                    Err(e) => {
                        s.images.remove(&key);
                        s.unreadable.insert(key);
                        s.notice = format!("Image read failed: {e}")
                    }
                },
                Update::Preview(id, r) => {
                    s.preview_busy = false;
                    if let Some(job) = s.running.get_mut(&id)
                        && let Ok(img) = r
                    {
                        job.preview = Some(Studio::texture(ctx, img))
                    }
                }
            }
        }
        s.gate.clear();
        if let Some(i) = m.next() {
            let ram = self.sample.as_ref().map(|h| h.total - h.used);
            let vram = self.sample.as_ref().and_then(|h| h.free_vram);
            if m.paused {
                s.gate = "Queue paused".into()
            } else if let Err(reason) = m.limits.gate(
                s.running.len(),
                self.job.is_some() || self.checking || self.desk.busy() || self.runner.busy(),
                ram,
                vram,
            ) {
                s.gate = reason.into()
            } else {
                s.dispatch(m, i);
                records.push(format!(
                    "Dispatch image #{} to 127.0.0.1:{}",
                    i + 1,
                    m.jobs[i].port
                ))
            }
        }
        if !records.is_empty() {
            for line in records {
                self.record(line)
            }
            self.persist()
        }
    }
}
fn select(ui: &mut Ui, label: &str, value: &mut String, choices: &[String], optional: bool) {
    ui.label(label);
    if choices.is_empty() {
        ui.add(
            TextEdit::singleline(value)
                .desired_width(f32::INFINITY)
                .hint_text("Server filename"),
        );
        return;
    }
    ComboBox::from_id_salt(label)
        .width(ui.available_width())
        .selected_text(if value.is_empty() {
            if optional { "None" } else { "Choose…" }
        } else {
            value.as_str()
        })
        .show_ui(ui, |ui| {
            if optional {
                ui.selectable_value(value, String::new(), "None");
            }
            for x in choices {
                ui.selectable_value(value, x.clone(), x);
            }
        });
}
fn inspector(ui: &mut Ui, s: &mut Studio, d: &mut Draft, port: u16) {
    ui.strong("Generation settings");
    ui.separator();
    let previous = d.mode;
    ComboBox::from_id_salt("mode")
        .width(ui.available_width())
        .selected_text(d.mode.label())
        .show_ui(ui, |ui| {
            for mode in [
                Mode::Text,
                Mode::Image,
                Mode::Inpaint,
                Mode::Outpaint,
                Mode::Upscale,
                Mode::Workflow,
            ] {
                ui.selectable_value(&mut d.mode, mode, mode.label());
            }
        });
    if previous != d.mode {
        s.review = false
    }
    if d.mode == Mode::Workflow {
        ui.weak("Edit the JSON directly. The queued job uses that exact API graph.");
        return;
    }
    let c = &s.catalog;
    if d.mode != Mode::Text {
        select(ui, "Input", &mut d.input, &c.inputs, false);
        if d.mode == Mode::Inpaint {
            ui.weak("Transparent areas in the input PNG define the mask.");
        }
        ui.add(TextEdit::singleline(&mut s.upload).hint_text("Local image path"));
        if ui
            .add_enabled(
                !s.working && !s.upload.is_empty(),
                Button::new("Upload to ComfyUI"),
            )
            .clicked()
        {
            s.working = true;
            let tx = s.tx.clone();
            let path = PathBuf::from(s.upload.trim().trim_matches('"'));
            tokio::spawn(async move {
                let _ = tx.send(Update::Uploaded(
                    async { Comfy::local(port)?.upload(path).await }.await,
                ));
            });
        }
        if d.mode == Mode::Upscale {
            ui.add(Slider::new(&mut d.scale, 1.0..=8.0).text("Scale"));
            ui.weak("Lanczos resize • no checkpoint required");
            return;
        }
        if d.mode == Mode::Outpaint {
            ui.add(
                Slider::new(&mut d.padding, 8..=1024)
                    .step_by(8.)
                    .text("Border"),
            );
        }
        ui.add(Slider::new(&mut d.denoise, 0.0..=1.).text("Denoise"));
    }
    select(ui, "Checkpoint", &mut d.checkpoint, &c.checkpoints, false);
    if d.mode == Mode::Text {
        ui.horizontal(|ui| {
            ui.label("W");
            ui.add(DragValue::new(&mut d.width).range(64..=4096).speed(8.));
            ui.label("H");
            ui.add(DragValue::new(&mut d.height).range(64..=4096).speed(8.));
        });
        ui.add(Slider::new(&mut d.batch, 1..=16).text("Batch"));
    }
    ui.horizontal(|ui| {
        ui.label("Seed");
        ui.add(DragValue::new(&mut d.seed).range(0..=9007199254740991u64));
        if ui.small_button("+1").clicked() {
            d.seed = d.seed.wrapping_add(1) % 9007199254740992
        }
    });
    ui.add(Slider::new(&mut d.steps, 1..=150).text("Steps"));
    ui.add(Slider::new(&mut d.cfg, 0.0..=30.).text("CFG"));
    select(ui, "Sampler", &mut d.sampler, &c.samplers, false);
    select(ui, "Scheduler", &mut d.scheduler, &c.schedulers, false);
    select(ui, "LoRA", &mut d.lora, &c.loras, true);
    if !d.lora.is_empty() {
        ui.add(Slider::new(&mut d.strength, -2.0..=2.).text("Strength"));
    }
    select(ui, "VAE", &mut d.vae, &c.vaes, true);
    if d.mode != Mode::Text {
        select(
            ui,
            "ControlNet • uses input",
            &mut d.control,
            &c.controls,
            true,
        );
    }
}
impl App {
    pub(super) fn media_toolbar(&mut self, ui: &mut Ui) {
        let m = &mut self.w.media;
        let s = &mut self.studio;
        ui.horizontal_wrapped(|ui| {
            ui.strong("ComfyUI");
            ui.monospace("127.0.0.1");
            if ui
                .add_enabled(!s.working, DragValue::new(&mut m.port).range(1..=65535))
                .changed()
            {
                s.online = false;
                s.catalog = Default::default();
                s.notice.clear()
            }
            if ui
                .add_enabled(
                    !s.working,
                    Button::new(if s.online { "Refresh" } else { "Connect" }),
                )
                .clicked()
            {
                s.connect(m.port)
            }
            if s.working {
                ui.spinner();
            }
            ui.separator();
            if ui.button("+ Session").clicked() {
                m.sessions.push(Session::default());
                m.tab = m.sessions.len() - 1;
                s.review = false
            }
            ui.checkbox(&mut self.w.sidebar, "History");
            ui.checkbox(&mut self.w.inspector, "Inspector");
            ui.checkbox(&mut self.w.logs, "Logs");
            if self.library.downloads.enabled {
                ui.colored_label(Color32::YELLOW, "HF online");
            } else {
                ui.colored_label(GREEN, "Local only");
            }
        });
        if !s.notice.is_empty() {
            ui.horizontal(|ui| {
                if ui.small_button("×").clicked() {
                    s.notice.clear()
                }
                ui.add(Label::new(&s.notice).truncate())
                    .on_hover_text(&s.notice);
            });
        }
    }
    pub(super) fn media_workspace(&mut self, ctx: &Context) {
        let m = &mut self.w.media;
        let s = &mut self.studio;
        TopBottomPanel::bottom("imagequeue")
            .resizable(true)
            .default_height(125.)
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.strong(format!("Image queue   {}", m.outstanding()));
                    if ui
                        .button(if m.paused { "Resume" } else { "Pause" })
                        .clicked()
                    {
                        m.paused = !m.paused
                    }
                    ui.label("Max in flight");
                    ui.add(DragValue::new(&mut m.limits.parallel).range(1..=4));
                    ui.label("Min free GiB   RAM");
                    ui.add(
                        DragValue::new(&mut m.limits.ram)
                            .range(0.0..=512.)
                            .speed(0.25),
                    );
                    ui.label("VRAM");
                    ui.add(
                        DragValue::new(&mut m.limits.vram)
                            .range(0.0..=128.)
                            .speed(0.25),
                    );
                    ui.colored_label(BLUE, &s.gate);
                });
                ui.separator();
                ScrollArea::vertical().id_salt("tasks").show(ui, |ui| {
                    let mut ids: Vec<_> = (0..m.jobs.len()).collect();
                    ids.sort_by_key(|&i| {
                        let j = &m.jobs[i];
                        match j.stage {
                            Stage::Running => (0, 0, i),
                            Stage::Queued => (1, u64::MAX - j.priority, i),
                            _ => (2, 0, usize::MAX - i),
                        }
                    });
                    for id in ids.into_iter().take(m.outstanding() + 30) {
                        let j = &m.jobs[id];
                        let stage = j.stage;
                        let status = j.message.clone();
                        let port = j.port;
                        let has_prompt = !j.prompt.is_empty();
                        ui.horizontal(|ui| {
                            if ui
                                .selectable_label(
                                    m.sessions[m.tab].selected.is_some_and(|(x, _)| x == id),
                                    format!("#{}  {:?}  :{}", id + 1, stage, port),
                                )
                                .clicked()
                            {
                                m.sessions[m.tab].selected = Some((id, 0))
                            }
                            if let Some(r) = s.running.get(&id)
                                && let Some(f) = r.rx.borrow().fraction
                            {
                                ui.add(ProgressBar::new(f).desired_width(100.).show_percentage());
                            }
                            if stage == Stage::Queued && ui.small_button("Move first").clicked() {
                                m.promote(id)
                            }
                            if (stage == Stage::Queued
                                || s.running.get(&id).is_some_and(|r| r.cancel.is_some()))
                                && ui.small_button("Cancel").clicked()
                            {
                                s.cancel(m, id)
                            }
                            if has_prompt
                                && matches!(
                                    stage,
                                    Stage::Interrupted | Stage::Failed | Stage::Cancelled
                                )
                                && ui
                                    .add_enabled(!s.active(), Button::new("Fetch output"))
                                    .on_hover_text("Fetch from ComfyUI without rerunning")
                                    .clicked()
                            {
                                s.recover(m, id);
                            }
                            if matches!(
                                stage,
                                Stage::Cancelled | Stage::Failed | Stage::Interrupted
                            ) && ui.small_button("Edit & retry").clicked()
                            {
                                m.sessions[m.tab].draft = m.jobs[id].draft.clone();
                                m.sessions[m.tab].selected = Some((id, 0));
                                s.review = false
                            }
                            ui.add(Label::new(&status).truncate()).on_hover_text(status);
                        });
                    }
                });
            });
        if self.w.sidebar {
            SidePanel::left("images-history")
                .default_width(205.)
                .show(ctx, |ui| {
                    ui.add_space(6.);
                    ui.strong("Image history");
                    ui.separator();
                    let items: Vec<_> = m
                        .jobs
                        .iter()
                        .enumerate()
                        .rev()
                        .flat_map(|(id, j)| {
                            j.assets
                                .iter()
                                .enumerate()
                                .map(move |(k, name)| (id, k, name))
                        })
                        .collect();
                    if items.is_empty() {
                        ui.weak("Saved outputs appear here.");
                    }
                    ScrollArea::vertical().show_rows(ui, 86., items.len(), |ui, range| {
                        for row in range {
                            let (id, k, name) = items[row];
                            let j = &m.jobs[id];
                            ui.horizontal(|ui| {
                                if let Some(t) = s.load(name, true) {
                                    if ui
                                        .add(
                                            Button::image((
                                                t.id(),
                                                fit(t.size_vec2(), vec2(80., 78.)),
                                            ))
                                            .selected(m.sessions[m.tab].selected == Some((id, k))),
                                        )
                                        .clicked()
                                    {
                                        m.sessions[m.tab].selected = Some((id, k))
                                    }
                                } else {
                                    ui.allocate_space(vec2(80., 78.));
                                }
                                ui.vertical(|ui| {
                                    if ui.button(format!("#{} / {}", id + 1, k + 1)).clicked() {
                                        m.sessions[m.tab].selected = Some((id, k))
                                    }
                                    ui.small(j.draft.mode.label());
                                    if ui.small_button("Reuse").clicked() {
                                        m.sessions[m.tab].draft = j.draft.clone();
                                        m.sessions[m.tab].selected = Some((id, k));
                                        s.review = false
                                    }
                                })
                            });
                            ui.add_space(4.);
                        }
                    });
                });
        }
        if self.w.inspector {
            SidePanel::right("imageparams")
                .default_width(255.)
                .show(ctx, |ui| {
                    ScrollArea::vertical().show(ui, |ui| {
                        inspector(ui, s, &mut m.sessions[m.tab].draft, m.port);
                        ui.separator();
                        ui.strong("Import API workflow");
                        ui.add(
                            TextEdit::singleline(&mut s.path).hint_text("Absolute JSON file path"),
                        );
                        if ui
                            .add_enabled(
                                !s.working && !s.path.is_empty(),
                                Button::new("Import as new session"),
                            )
                            .clicked()
                        {
                            let tx = s.tx.clone();
                            let path = PathBuf::from(s.path.trim().trim_matches('"'));
                            s.working = true;
                            tokio::task::spawn_blocking(move || {
                                let r = (|| {
                                    let text = String::from_utf8(generation::read_bounded(
                                        &path,
                                        4 * 1024 * 1024,
                                    )?)?;
                                    Ok(serde_json::to_string_pretty(&generation::parse(&text)?)?)
                                })();
                                let _ = tx.send(Update::Import(r));
                            });
                        }
                    });
                });
        }
        CentralPanel::default().show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                for i in 0..m.sessions.len() {
                    if ui.selectable_label(m.tab == i, format!("Session {}", i + 1)).clicked() {
                        m.tab = i;
                        s.review = false
                    }
                }
                if m.sessions.len() > 1 && ui.small_button("Close session").clicked() {
                    m.sessions.remove(m.tab);
                    m.tab = m.tab.min(m.sessions.len() - 1);
                    s.review = false
                }
            });
            ui.separator();
            let draft = &mut m.sessions[m.tab].draft;
            match draft.mode {
                Mode::Workflow => {
                    ui.weak("API JSON • imported nodes can execute code on the server. Review all nodes and paths.");
                    ScrollArea::vertical()
                        .id_salt("graph")
                        .max_height((ui.available_height() * 0.43).max(100.))
                        .show(ui, |ui| {
                            if ui
                                .add(
                                    TextEdit::multiline(&mut draft.source)
                                        .code_editor()
                                        .desired_rows(7)
                                        .desired_width(f32::INFINITY),
                                )
                                .changed()
                            {
                                s.review = false
                            }
                        });
                    ui.checkbox(&mut s.review, "I reviewed and trust this workflow and its server nodes");
                }
                Mode::Upscale => {
                    ui.strong("Upscale input image");
                }
                _ => {
                    ui.add(
                        TextEdit::multiline(&mut draft.positive)
                            .hint_text("Positive prompt")
                            .desired_width(f32::INFINITY)
                            .desired_rows(2),
                    );
                    ui.add(
                        TextEdit::multiline(&mut draft.negative)
                            .hint_text("Negative prompt")
                            .desired_width(f32::INFINITY)
                            .desired_rows(1),
                    );
                }
            }
            let ready = draft.mode != Mode::Workflow || s.review;
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(ready, Button::new("Queue image").fill(Color32::from_rgb(37, 94, 163))).clicked() {
                    match m.enqueue(m.sessions[m.tab].draft.clone(), m.port) {
                        Ok(id) => s.notice = format!("Queued image #{}", id + 1),
                        Err(e) => s.notice = format!("{e:#}"),
                    }
                }
                if ui.button("Edit as API JSON").clicked() {
                    let d = &mut m.sessions[m.tab].draft;
                    match d.graph() {
                        Ok(g) => {
                            d.source = serde_json::to_string_pretty(&g).unwrap();
                            d.mode = Mode::Workflow;
                            s.review = false
                        }
                        Err(e) => s.notice = e.to_string(),
                    }
                }
                ui.checkbox(&mut s.metadata, "Metadata");
            });
            ui.separator();
            if let Some((id, k)) = m.sessions[m.tab].selected
                && let Some(j) = m.jobs.get(id)
            {
                ui.horizontal_wrapped(|ui| {
                    ui.strong(format!("#{}  {:?}", id + 1, j.stage));
                    if j.assets.len() > 1 {
                        for n in 0..j.assets.len() {
                            if ui.selectable_label(k == n, (n + 1).to_string()).clicked() {
                                m.sessions[m.tab].selected = Some((id, n))
                            }
                        }
                    }
                    if let Some(name) = j.assets.get(k)
                        && let Ok(path) = generation::asset(&s.dir, name)
                        && ui.button("Copy path").clicked()
                    {
                        ctx.copy_text(path.display().to_string())
                    }
                    if ui.small_button("Restore settings").clicked() {
                        m.sessions[m.tab].draft = j.draft.clone();
                        s.review = false;
                    }
                });
                if s.metadata {
                    ScrollArea::both().show(ui, |ui| {
                        ui.monospace(format!("Created (Unix) {}   Port {}\nPrompt ID {}", j.created, j.port, j.prompt));
                        if let Ok(g) = j.draft.graph() {
                            ui.monospace(serde_json::to_string_pretty(&g).unwrap());
                        }
                    });
                } else {
                    let texture = if let Some(name) = j.assets.get(k) {
                        s.load(name, false)
                    } else {
                        s.running.get(&id).and_then(|r| r.preview.clone())
                    };
                    if let Some(t) = texture {
                        let size = fit(t.size_vec2(), ui.available_size());
                        ui.centered_and_justified(|ui| {
                            ui.add(Image::new((t.id(), size)).fit_to_exact_size(size));
                        });
                    } else {
                        ui.label(&j.message);
                    }
                }
            } else {
                ui.centered_and_justified(|ui| {
                    ui.weak("Connect to ComfyUI, choose a checkpoint or import an API workflow.");
                });
            }
        });
    }
}
fn fit(size: Vec2, bounds: Vec2) -> Vec2 {
    size * (bounds.x / size.x).min(bounds.y / size.y).max(0.01)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queue_restore() {
        let mut m = Media::default();
        for _ in 0..3 {
            m.enqueue(
                Draft {
                    checkpoint: "local".into(),
                    ..Default::default()
                },
                8188,
            )
            .unwrap();
        }
        assert_eq!(m.next(), Some(0));
        m.promote(2);
        assert_eq!(m.next(), Some(2));
        let mut studio = Studio::new(PathBuf::new());
        studio.cancel(&mut m, 2);
        assert_eq!(m.next(), Some(0));
        m.jobs[0].stage = Stage::Running;
        let mut copy: Media = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        copy.restore();
        assert!(copy.paused);
        assert_eq!(copy.jobs[0].stage, Stage::Interrupted);
        assert_eq!(copy.next(), Some(1));
        assert_eq!(copy.jobs[2].stage, Stage::Cancelled)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "Requires isolated CPU ComfyUI on port 18188"]
    async fn live_comfy_workspace() -> anyhow::Result<()> {
        let dir = std::env::current_dir()?
            .join("../../target")
            .join(format!("comfy-workspace-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let db = dir.join("workbench.sqlite");
        let assets = dir.join("assets");
        let ctx = Context::default();
        let mut app = App::new(Store::open(&db)?, Workspace::default());
        app.studio = Studio::new(assets.clone());
        let m = &mut app.w.media;
        m.open = true;
        m.port = 18188;
        let source = include_str!("../../../assets/diagnostic-api.json").to_owned();
        m.sessions[0].draft = Draft {
            mode: Mode::Workflow,
            source: source.clone(),
            ..Default::default()
        };
        m.enqueue(m.sessions[0].draft.clone(), m.port)?;
        m.enqueue(m.sessions[0].draft.clone(), m.port)?;
        m.promote(1);
        m.paused = true;
        app.media_poll(&ctx);
        assert!(!app.studio.active());
        app.w.media.paused = false;
        let deadline = Instant::now() + Duration::from_secs(30);
        while app.w.media.outstanding() > 0 {
            app.poll();
            app.media_poll(&ctx);
            if app.w.media.paused || Instant::now() > deadline {
                anyhow::bail!("Queue {:?} / {}", app.log, app.studio.gate)
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert!(
            app.log
                .iter()
                .find(|line| line.starts_with("Dispatch image"))
                .unwrap()
                .contains("#2")
        );
        for j in &app.w.media.jobs {
            assert_eq!(j.stage, Stage::Complete, "{}", j.message);
            assert!(!j.prompt.is_empty());
            assert_eq!(j.assets.len(), 1);
        }
        drop(app);
        let restored = Workspace::restore(&Store::open(&db)?)?;
        assert!(restored.media.open);
        assert_eq!(restored.media.jobs[0].draft.source, source);
        let file = generation::asset(&assets, &restored.media.jobs[1].assets[0])?;
        let thumb = generation::resized(&std::fs::read(file)?, 160)?;
        assert_eq!(thumb.dimensions(), (160, 120));
        println!("Verified workspace {}", dir.display());
        Ok(())
    }
}

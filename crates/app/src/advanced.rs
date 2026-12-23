use super::*;
use anyhow::Result;
use std::path::PathBuf;
use tokio::sync::watch;
use workbench_advanced::{
    self as tools,
    audio::Speech,
    workflow::{ChatTarget, Environment, Manifest, Registry, StepResult},
};
use workbench_generation::{Comfy, Outcome, Progress, Video, parse, read_bounded};

#[derive(Serialize, Deserialize, PartialEq, Clone, Copy, Debug)]
pub(super) enum Page {
    Audio,
    Video,
    Workflows,
    Extensions,
}
impl Page {
    pub const ALL: [Self; 4] = [Self::Audio, Self::Video, Self::Workflows, Self::Extensions];
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Session {
    pub page: Option<Page>,
    speech: Speech,
    text: String,
    audio_path: String,
    video: Video,
    custom: bool,
    graph: String,
    port: u16,
    request: Option<(u16, String)>,
    outputs: Vec<PathBuf>,
    registry: Registry,
    plan: Option<Manifest>,
    step: usize,
    goal: String,
    working: String,
    history: Vec<String>,
}
impl Session {
    fn load(&mut self, plan: Manifest) {
        self.plan = Some(plan);
        self.step = 0;
        self.history.clear();
        self.page = Some(Page::Workflows);
    }
    fn remember(&mut self, path: PathBuf) {
        self.outputs.insert(0, path);
        self.outputs.truncate(100)
    }
}
enum Done {
    Text(String),
    File(PathBuf),
    Video(Vec<PathBuf>),
    Uploaded(String),
    Graph(String),
    Plan(Manifest),
    Review(Manifest),
    Executed(StepResult),
    Status(String),
}
struct Job {
    label: String,
    result: oneshot::Receiver<Result<Done>>,
    stop: Option<oneshot::Sender<()>>,
    progress: Option<watch::Receiver<Progress>>,
}
#[derive(Default)]
pub(super) struct Runner {
    job: Option<Job>,
    notice: String,
    failed: bool,
    dir: PathBuf,
    review: Option<Manifest>,
    trusted: bool,
    manifest: String,
    import: String,
    upload: String,
    output: String,
    selected: usize,
    confirm: Option<usize>,
}
impl Runner {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }
    pub fn set_dir(&mut self, dir: PathBuf) {
        self.dir = dir
    }
    fn start(&mut self, label: &str, work: impl Future<Output = Result<Done>> + Send + 'static) {
        let (cancel, mut stop) = oneshot::channel();
        let (tx, result) = oneshot::channel();
        tokio::spawn(async move {
            let outcome = tokio::select! {biased;
            _=&mut stop=>Ok(Done::Status("Cancelled".into())),
            out=work=>out
            };
            let _ = tx.send(outcome);
        });
        self.job = Some(Job {
            label: label.into(),
            result,
            stop: Some(cancel),
            progress: None,
        });
        self.notice.clear();
    }
    fn render(&mut self, port: u16, graph: serde_json::Value) {
        let (cancel, stop) = oneshot::channel();
        let (tx, result) = oneshot::channel();
        let (updates, rx) = watch::channel(Progress::default());
        let folder = self.dir.join("videos");
        tokio::spawn(async move {
            let result = async {
                let status = Comfy::video(port)?
                    .run(graph, folder.clone(), updates, stop)
                    .await?;
                Ok(match status {
                    Outcome::Saved(names) => {
                        Done::Video(names.into_iter().map(|n| folder.join(n)).collect())
                    }
                    Outcome::Cancelled => Done::Status("Video cancelled".into()),
                })
            }
            .await;
            let _ = tx.send(result);
        });
        self.job = Some(Job {
            label: "ComfyUI video".into(),
            result,
            stop: Some(cancel),
            progress: Some(rx),
        });
        self.notice.clear();
    }
    fn fail(&mut self, e: anyhow::Error) {
        self.failed = true;
        self.notice = format!("{e:#}")
    }
    fn finish(&mut self, state: &mut Session, result: Result<Done>) {
        self.failed = false;
        match result {
            Err(e) => self.fail(e),
            Ok(Done::Status(s)) => self.notice = s,
            Ok(Done::File(p)) => {
                self.notice = format!("Saved {}", p.display());
                state.remember(p);
                self.selected = 0;
            }
            Ok(Done::Text(t)) => {
                state.text = t;
                self.notice = "Transcription ready".into()
            }
            Ok(Done::Uploaded(name)) => {
                state.video.image = name.clone();
                self.notice = format!("Uploaded {name}");
            }
            Ok(Done::Video(files)) => {
                self.notice = format!("Saved {} video outputs", files.len());
                for f in files {
                    state.remember(f)
                }
                self.selected = 0;
                state.request = None;
            }
            Ok(Done::Graph(g)) => {
                state.graph = g;
                state.custom = true;
                self.trusted = false;
                self.notice = "Review the graph before submitting".into()
            }
            Ok(Done::Review(m)) => {
                self.review = Some(m);
                self.notice = "Review the requested actions before installing".into()
            }
            Ok(Done::Plan(m)) => {
                state.load(m);
                self.notice = "Plan ready. No steps have run.".into()
            }
            Ok(Done::Executed(result)) => {
                if let Some(plan) = &state.plan
                    && let Some(step) = plan.steps.get(state.step)
                {
                    state
                        .history
                        .push(format!("{}   {}", state.step + 1, step.label()));
                    state.step += 1;
                    state.working = result.text;
                    if let Some(note) = result.note {
                        self.notice = format!("Saved {}", note.display());
                        state.remember(note);
                        self.selected = 0;
                    } else {
                        self.notice = "Step complete. Review the result.".into()
                    }
                }
            }
        }
    }
    fn playback(&mut self, path: PathBuf, video: bool) {
        self.start("Playing", async move {
            tools::play(&path, video).await?;
            Ok(Done::Status("Playback ended".into()))
        });
    }
    fn files(&mut self, ui: &mut Ui, state: &Session) {
        ui.strong("Recent outputs");
        ui.separator();
        ScrollArea::vertical().max_height(280.).show(ui, |ui| {
            for (i, path) in state.outputs.iter().enumerate() {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                if ui
                    .add(Button::selectable(self.selected == i, name).truncate())
                    .on_hover_text(path.display().to_string())
                    .clicked()
                {
                    self.selected = i;
                    self.output.clear()
                }
            }
        });
        if let Some(path) = state.outputs.get(self.selected) {
            ui.separator();
            let ext = path.extension().unwrap_or_default().to_string_lossy();
            ui.horizontal_wrapped(|ui| {
                if matches!(ext.as_ref(), "wav" | "mp4" | "webm" | "gif" | "mov" | "mkv")
                    && ui.button("Play / preview").clicked()
                {
                    self.playback(path.clone(), ext != "wav")
                }
                if ui.button("Copy path").clicked() {
                    ui.ctx().copy_text(path.display().to_string())
                }
            });
            ui.add(
                TextEdit::singleline(&mut self.output)
                    .hint_text(format!("Full destination path (.{ext})")),
            );
            if ui
                .add_enabled(!self.output.is_empty(), Button::new("Export copy"))
                .clicked()
            {
                let from = path.clone();
                let to = path_of(&self.output);
                self.start("Export", async move {
                    tokio::task::spawn_blocking(move || tools::export(&from, &to)).await??;
                    Ok(Done::Status("Copy exported".into()))
                });
            }
        } else {
            ui.weak("Speech, videos and saved notes appear here.");
        }
    }
    fn audio(&mut self, ui: &mut Ui, a: &mut Session) {
        let s = &mut a.speech;
        ui.strong("Speech to text");
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.monospace("127.0.0.1");
            ui.add(DragValue::new(&mut s.port).range(1..=65535));
            ui.checkbox(&mut s.whisper_cpp, "whisper.cpp /inference");
            if !s.whisper_cpp {
                ui.label("Model");
                ui.add(TextEdit::singleline(&mut s.model).desired_width(135.));
            }
            ui.label("Language");
            ui.add(
                TextEdit::singleline(&mut s.language)
                    .hint_text("auto")
                    .desired_width(62.),
            );
        });
        ui.add(
            TextEdit::singleline(&mut a.audio_path)
                .desired_width(f32::INFINITY)
                .hint_text("Drop a local recording here or enter a full path"),
        );
        ui.horizontal(|ui| {
            if ui.button("Transcribe").clicked() {
                let speech = s.clone();
                let path = path_of(&a.audio_path);
                self.start("Transcribing", async move {
                    Ok(Done::Text(speech.transcribe(path).await?))
                })
            }
            if ui.button("Play recording").clicked() {
                self.playback(path_of(&a.audio_path), false)
            }
        });
        ui.add_space(12.);
        ui.strong("Transcript / speech text");
        ui.add(
            TextEdit::multiline(&mut a.text)
                .desired_rows(9)
                .desired_width(f32::INFINITY)
                .hint_text("Enter text or transcribe a recording above"),
        );
        ui.horizontal(|ui| {
            if ui.button("Copy").clicked() {
                ui.ctx().copy_text(a.text.clone())
            }
            if ui.button("Save transcript").clicked() {
                let text = a.text.clone();
                let dir = self.dir.join("transcripts");
                self.start("Saving", async move {
                    let path = tools::new_asset(&dir, "txt")?;
                    tools::write_new(&path, text.as_bytes())?;
                    Ok(Done::File(path))
                })
            }
            if ui.button("Use in workflow").clicked() {
                a.working = a.text.clone();
                a.page = Some(Page::Workflows);
            }
        });
        ui.add_space(12.);
        ui.strong("Text to speech");
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if cfg!(windows) {
                ui.checkbox(&mut s.windows, "Windows offline voice");
            }
            if s.windows {
                ui.add(
                    TextEdit::singleline(&mut s.desktop_voice)
                        .hint_text("Default voice or installed name"),
                );
                ui.add(Slider::new(&mut s.rate, -10..=10).text("Speed"));
            } else {
                ui.monospace("127.0.0.1");
                ui.add(DragValue::new(&mut s.tts_port).range(1..=65535));
                ui.label("Model");
                ui.add(TextEdit::singleline(&mut s.tts_model).desired_width(120.));
                ui.label("Voice");
                ui.add(TextEdit::singleline(&mut s.voice).desired_width(120.));
            }
        });
        if ui
            .add_enabled(!a.text.trim().is_empty(), Button::new("Synthesize WAV"))
            .clicked()
        {
            let speech = s.clone();
            let text = a.text.clone();
            let dir = self.dir.join("speech");
            self.start("Synthesizing speech", async move {
                Ok(Done::File(speech.speak(&text, &dir).await?))
            });
        }
        ui.weak("Playback opens FFplay. No microphone capture or automatic playback.");
    }
    fn video(&mut self, ui: &mut Ui, a: &mut Session) {
        if a.port == 0 {
            a.port = 8188
        }
        ui.horizontal_wrapped(|ui| {
            ui.strong("ComfyUI video");
            ui.monospace("127.0.0.1");
            ui.add(DragValue::new(&mut a.port).range(1..=65535));
            ui.checkbox(&mut a.custom, "API workflow");
        });
        let port = a.port;
        ui.separator();
        if a.custom {
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(&mut self.import)
                        .desired_width((ui.available_width() - 98.).max(60.))
                        .hint_text("Absolute workflow JSON path"),
                );
                if ui.button("Import").clicked() {
                    let path = path_of(&self.import);
                    self.start("Reading workflow", async move {
                        tokio::task::spawn_blocking(move || {
                            let data = read_bounded(&path, 4 * 1024 * 1024)?;
                            Ok(Done::Graph(serde_json::to_string_pretty(&parse(
                                std::str::from_utf8(&data)?,
                            )?)?))
                        })
                        .await?
                    });
                }
            });
            if ui
                .add(
                    TextEdit::multiline(&mut a.graph)
                        .code_editor()
                        .desired_rows(14)
                        .desired_width(f32::INFINITY),
                )
                .changed()
            {
                self.trusted = false
            }
            ui.checkbox(
                &mut self.trusted,
                "I reviewed and trust this graph and the server nodes",
            );
            ui.weak(
                "Use SaveVideo or a compatible output. Custom nodes can run code on the server.",
            );
        } else {
            let v = &mut a.video;
            ui.horizontal(|ui| {
                ui.selectable_value(&mut v.text, true, "Text to video");
                ui.selectable_value(&mut v.text, false, "Image to video");
            });
            if v.text {
                ui.label("Keyframe prompt");
                ui.add(
                    TextEdit::multiline(&mut v.prompt)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY),
                );
                ui.label("Text-to-image checkpoint on server");
                ui.text_edit_singleline(&mut v.checkpoint);
            } else {
                ui.label("ComfyUI input filename");
                ui.text_edit_singleline(&mut v.image);
                ui.horizontal(|ui| {
                    ui.add(TextEdit::singleline(&mut self.upload).hint_text("Local image path"));
                    if ui.button("Upload").clicked() {
                        let path = path_of(&self.upload);
                        self.start("Uploading input", async move {
                            Ok(Done::Uploaded(Comfy::local(port)?.upload(path).await?))
                        })
                    }
                });
            }
            ui.label("Stable Video Diffusion checkpoint on server");
            ui.text_edit_singleline(&mut v.svd);
            ui.horizontal_wrapped(|ui| {
                ui.label("Frames");
                ui.add(DragValue::new(&mut v.frames).range(2..=64));
                ui.label("FPS");
                ui.add(DragValue::new(&mut v.fps).range(1..=60));
                ui.label("Steps");
                ui.add(DragValue::new(&mut v.steps).range(1..=100));
                ui.label("Motion");
                ui.add(DragValue::new(&mut v.motion).range(1..=1023));
                ui.label("Seed");
                ui.add(DragValue::new(&mut v.seed).range(0..=9007199254740991u64));
            });
            ui.weak("SVD • 1024 × 576 • MP4. Text mode renders a keyframe first.");
            if ui.button("Inspect / edit graph").clicked() {
                match v.graph() {
                    Ok(g) => {
                        a.graph = serde_json::to_string_pretty(&g).unwrap();
                        a.custom = true;
                        self.trusted = false
                    }
                    Err(e) => self.fail(e),
                }
            }
        }
        if ui
            .add_enabled(!a.custom || self.trusted, Button::new("Generate video"))
            .clicked()
        {
            match if a.custom {
                parse(&a.graph)
            } else {
                a.video.graph()
            } {
                Ok(graph) => {
                    a.request = None;
                    self.render(port, graph)
                }
                Err(e) => self.fail(e),
            }
        }
        if let Some((old_port, id)) = a.request.clone() {
            ui.monospace(format!(":{old_port}  {id}"));
            if ui.button("Fetch previous output").clicked() {
                let dir = self.dir.join("videos");
                self.start("Recovering video", async move {
                    let Outcome::Saved(names) = Comfy::video(old_port)?.recover(&id, &dir).await?
                    else {
                        anyhow::bail!("Cancelled")
                    };
                    Ok(Done::Video(
                        names.into_iter().map(|f| dir.join(f)).collect(),
                    ))
                });
            }
        }
    }
    fn workflows(
        &mut self,
        ui: &mut Ui,
        a: &mut Session,
        environment: Environment,
        collection: &str,
    ) {
        ui.strong("Supervised workflow");
        ui.separator();
        ui.label("Goal");
        ui.add(
            TextEdit::multiline(&mut a.goal)
                .desired_rows(2)
                .desired_width(f32::INFINITY)
                .hint_text("What should the workflow achieve?"),
        );
        ui.horizontal_wrapped(|ui| {
            let target = environment.chat.clone();
            ui.monospace(format!(
                "{} :{}  {}",
                target.backend.label(),
                target.port,
                target.model
            ));
            if ui
                .add_enabled(
                    !target.model.is_empty() && !a.goal.trim().is_empty(),
                    Button::new("Send goal to local planner"),
                )
                .clicked()
            {
                let goal = a.goal.clone();
                self.start("Planning", async move {
                    Ok(Done::Plan(target.plan(goal).await?))
                })
            }
            if ui.button("Load cleanup example").clicked() {
                a.load(
                    Manifest::parse(include_str!("../../../extensions/clean-notes.json")).unwrap(),
                )
            }
        });
        ui.weak("The planner receives only the goal. Review each action and its current input before approval.");
        ui.label("Working text");
        ui.add(
            TextEdit::multiline(&mut a.working)
                .desired_width(f32::INFINITY)
                .desired_rows(8),
        );
        ui.horizontal(|ui| {
            if ui.button("Copy text").clicked() {
                ui.ctx().copy_text(a.working.clone())
            }
            if ui.button("Clear plan").clicked() {
                a.plan = None;
                a.history.clear();
                a.step = 0
            }
        });
        if let Some(plan) = &a.plan {
            ui.separator();
            ui.strong(&plan.name);
            ui.label(&plan.description);
            for (i, step) in plan.steps.iter().enumerate() {
                ui.colored_label(
                    if i < a.step {
                        GREEN
                    } else if i == a.step {
                        BLUE
                    } else {
                        Color32::LIGHT_GRAY
                    },
                    format!("{}   {}", i + 1, step.label()),
                );
            }
            if let Some(step) = plan.steps.get(a.step).cloned() {
                ui.separator();
                ui.strong("Pending approval");
                ui.monospace(serde_json::to_string_pretty(&step).unwrap());
                ui.weak(format!(
                    "Search scope: {collection} • {}. Notes: {}",
                    environment.retrieval.settings.key(),
                    environment.notes.display()
                ));
                if ui
                    .button(format!("Approve and run step {}", a.step + 1))
                    .clicked()
                {
                    let input = a.working.clone();
                    let goal = a.goal.clone();
                    self.start("Running approved step", async move {
                        Ok(Done::Executed(
                            environment.execute(step, goal, input).await?,
                        ))
                    });
                }
            } else {
                ui.colored_label(GREEN, "Workflow complete");
                if ui.button("Reset to step 1").clicked() {
                    a.step = 0;
                    a.history.clear()
                }
            }
        }
    }
    fn extensions(&mut self, ui: &mut Ui, a: &mut Session) {
        ui.strong("Workflow extensions");
        ui.separator();
        ui.weak("Schema 1 • declarative JSON only. No scripts, native libraries or automatic execution.");
        ui.horizontal(|ui| {
            ui.add(
                TextEdit::singleline(&mut self.manifest)
                    .desired_width((ui.available_width() - 100.).max(60.))
                    .hint_text("Absolute manifest path"),
            );
            if ui.button("Review").clicked() {
                let path = path_of(&self.manifest);
                self.review = None;
                self.start("Reviewing extension", async move {
                    Ok(Done::Review(
                        tokio::task::spawn_blocking(move || Manifest::read(&path)).await??,
                    ))
                });
            }
        });
        if let Some(item) = &self.review {
            ui.strong(&item.name);
            ui.label(&item.description);
            ui.monospace(serde_json::to_string_pretty(item).unwrap());
            if ui.button("Install disabled").clicked() {
                let item = self.review.take().unwrap();
                match a.registry.install(item) {
                    Ok(()) => {
                        self.notice = "Installed disabled".into();
                        self.failed = false
                    }
                    Err(e) => self.fail(e),
                }
            }
        }
        ui.separator();
        ui.strong("Installed");
        let mut change = None;
        let mut load = None;
        let mut remove = None;
        for (i, e) in a.registry.list().iter().enumerate() {
            ui.push_id(i, |ui| {
                ui.horizontal(|ui| {
                    let mut enabled = e.enabled;
                    if ui.checkbox(&mut enabled, &e.manifest.name).changed() {
                        change = Some((i, enabled))
                    }
                    if ui
                        .add_enabled(e.enabled, Button::new("Prepare workflow"))
                        .clicked()
                    {
                        load = Some(i)
                    }
                    if self.confirm == Some(i) {
                        if ui.small_button("Confirm removal").clicked() {
                            remove = Some(i)
                        }
                        if ui.small_button("Keep").clicked() {
                            self.confirm = None
                        }
                    } else if ui.small_button("Remove…").clicked() {
                        self.confirm = Some(i)
                    }
                });
                ui.label(&e.manifest.description);
                ui.collapsing("Review actions", |ui| {
                    ui.monospace(serde_json::to_string_pretty(&e.manifest).unwrap());
                });
            });
        }
        if let Some((i, enabled)) = change
            && let Err(e) = a.registry.enable(i, enabled)
        {
            self.fail(e)
        }
        if let Some(i) = load {
            match a.registry.load(i) {
                Ok(m) => a.load(m),
                Err(e) => self.fail(e),
            }
        }
        if let Some(i) = remove {
            a.registry.remove(i);
            self.confirm = None
        }
    }
}
fn path_of(value: &str) -> PathBuf {
    PathBuf::from(value.trim().trim_matches('"'))
}
impl App {
    pub(super) fn advanced_poll(&mut self) {
        let mut save = false;
        if let Some(job) = &mut self.runner.job {
            if let Some(rx) = &job.progress {
                let id = rx.borrow().prompt.clone();
                if !id.is_empty() && self.w.extra.request.is_none() {
                    self.w.extra.request = Some((self.w.extra.port, id));
                    save = true
                }
            }
            let done = match job.result.try_recv() {
                Ok(result) => Some(result),
                Err(oneshot::error::TryRecvError::Closed) => {
                    Some(Err(anyhow::anyhow!("Worker stopped unexpectedly")))
                }
                Err(_) => None,
            };
            if let Some(result) = done {
                let label = job.label.clone();
                self.runner.job = None;
                self.runner.finish(&mut self.w.extra, result);
                self.record(format!(
                    "{label} • {}",
                    if self.runner.failed {
                        "failed"
                    } else {
                        "ended"
                    }
                ));
                save = true
            }
        }
        if save {
            self.persist()
        }
    }
    pub(super) fn advanced_toolbar(&mut self, ui: &mut Ui) {
        let runner = &mut self.runner;
        ui.horizontal_wrapped(|ui| {
            if let Some(job) = &mut runner.job {
                ui.spinner();
                ui.strong(&job.label);
                if let Some(rx) = &job.progress {
                    let p = rx.borrow();
                    ui.label(&p.status);
                    if let Some(f) = p.fraction {
                        ui.add(ProgressBar::new(f).desired_width(140.).show_percentage());
                    }
                }
                if ui.button("Stop").clicked()
                    && let Some(stop) = job.stop.take()
                {
                    let _ = stop.send(());
                }
            } else {
                ui.strong("Ready");
            }
            if self.library.downloads.enabled {
                ui.colored_label(Color32::YELLOW, "HF online");
            } else {
                ui.colored_label(GREEN, "Local only");
            }
            ui.checkbox(&mut self.w.logs, "Logs");
            if !runner.notice.is_empty() {
                ui.add(
                    Label::new(RichText::new(&runner.notice).color(if runner.failed {
                        RED
                    } else {
                        BLUE
                    }))
                    .truncate(),
                )
                .on_hover_text(&runner.notice);
            }
        });
    }
    pub(super) fn advanced_workspace(&mut self, ctx: &Context, model: &str) {
        let a = &mut self.w.extra;
        let r = &mut self.runner;
        let busy = r.busy()
            || self.job.is_some()
            || self.studio.active()
            || self.checking
            || self.desk.busy();
        let page = a.page.unwrap();
        if !busy
            && let Some(path) =
                ctx.input(|i| i.raw.dropped_files.first().and_then(|f| f.path.clone()))
        {
            let path = path.display().to_string();
            match page {
                Page::Audio => a.audio_path = path,
                Page::Video if a.custom => r.import = path,
                Page::Video => r.upload = path,
                Page::Extensions => r.manifest = path,
                _ => (),
            }
        }
        SidePanel::right("advanced-files")
            .default_width(255.)
            .show(ctx, |ui| {
                ui.add_space(8.);
                ui.add_enabled_ui(!busy, |ui| r.files(ui, a));
            });
        CentralPanel::default().show(ctx, |ui| {
            if busy && !r.busy() {
                ui.weak("Waiting for another task. Stop it or wait for completion.");
            }
            ScrollArea::vertical()
                .id_salt(format!("{page:?}"))
                .show(ui, |ui| {
                    ui.add_enabled_ui(!busy, |ui| {
                        ui.add_space(8.);
                        match page {
                            Page::Audio => r.audio(ui, a),
                            Page::Video => r.video(ui, a),
                            Page::Extensions => r.extensions(ui, a),
                            Page::Workflows => {
                                let collection = self
                                    .desk
                                    .collections
                                    .iter()
                                    .find(|c| c.id == self.w.collection)
                                    .map_or("Unavailable", |c| c.name.as_str());
                                let chat = ChatTarget {
                                    backend: self.w.backend,
                                    port: self.w.port,
                                    model: if self.models.iter().any(|m| m == model) {
                                        model.to_owned()
                                    } else {
                                        String::new()
                                    },
                                };
                                let retrieval = workbench_knowledge::rag::Retrieval {
                                    db: self.knowledge_db.clone(),
                                    collection: self.w.collection,
                                    settings: self.w.embedding.clone(),
                                };
                                r.workflows(
                                    ui,
                                    a,
                                    Environment {
                                        chat,
                                        retrieval,
                                        notes: r.dir.join("notes"),
                                    },
                                    collection,
                                );
                            }
                        }
                    });
                });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restart_requires_next_approval() {
        let mut state = Session::default();
        state.load(Manifest::parse(include_str!("../../../extensions/clean-notes.json")).unwrap());
        let mut runner = Runner::default();
        runner.finish(
            &mut state,
            Ok(Done::Executed(StepResult {
                text: "review".into(),
                note: None,
            })),
        );
        let restored: Session =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(restored.step, 1);
        assert_eq!(restored.working, "review");
        assert!(restored.outputs.is_empty());
        assert!(!runner.busy());
    }
    #[tokio::test]
    async fn cancel_worker() {
        let mut r = Runner::default();
        r.start("test", std::future::pending());
        let mut job = r.job.take().unwrap();
        job.stop.take().unwrap().send(()).unwrap();
        assert!(matches!(job.result.await.unwrap().unwrap(),Done::Status(s) if s=="Cancelled"))
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn render_pages() -> Result<()> {
        let mut app = App::new(
            Store::open(std::path::Path::new(":memory:"))?,
            Workspace::default(),
        );
        app.checking = false;
        let ctx = Context::default();
        for page in Page::ALL {
            app.w.extra.page = Some(page);
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 820.))),
                    ..Default::default()
                },
                |ctx| app.advanced_workspace(ctx, ""),
            );
            assert!(!output.shapes.is_empty());
            assert!(!app.runner.busy());
        }
        Ok(())
    }
}

use super::*;
use workbench_core::Tuning;
fn option<T: emath::Numeric>(
    ui: &mut Ui,
    name: &str,
    v: &mut Option<T>,
    default: T,
    range: std::ops::RangeInclusive<T>,
    speed: f64,
) {
    ui.horizontal(|ui| {
        let mut active = v.is_some();
        if ui.checkbox(&mut active, name).changed() {
            *v = active.then_some(default)
        }
        if let Some(value) = v {
            ui.add(DragValue::new(value).speed(speed).range(range));
        }
    });
}
pub fn parameters(ui: &mut Ui, k: Backend, t: &mut Tuning) {
    ui.add_space(10.);
    ui.strong("Inference");
    ui.separator();
    ui.weak("Unchecked values use server defaults.");
    let caps = k.capabilities();
    option(ui, "Temperature", &mut t.temperature, 0.7, 0.0..=2.0, 0.01);
    option(ui, "Top P", &mut t.top_p, 0.95, 0.01..=1., 0.01);
    option(ui, "Max output", &mut t.limit, 1024, 1..=1048576, 8.);
    if caps.extended {
        option(ui, "Top K", &mut t.top_k, 40, 1..=10000, 1.);
        option(ui, "Repeat penalty", &mut t.repeat, 1.1, 0.01..=5., 0.01);
    }
    if caps.context {
        option(ui, "Context", &mut t.context, 4096, 128..=1048576, 128.);
        option(ui, "GPU layers", &mut t.gpu, 32, 0..=999, 1.);
    }
    if caps.seed {
        option(ui, "Seed", &mut t.seed, 42, 0..=i32::MAX as u32, 1.);
    }
    if caps.json {
        ui.checkbox(&mut t.json, "JSON object output");
    }
    if ui.small_button("Reset parameters").clicked() {
        *t = Tuning::default()
    }
    ui.separator();
}
impl App {
    pub(super) fn switch(&mut self, kind: Backend) {
        self.w.ports[self.w.backend as usize] = self.w.port;
        self.w.backend = kind;
        self.w.port = self.w.ports[kind as usize];
        self.compare.clear();
        self.process.clear();
        self.refresh();
    }
    pub(super) fn runtime_poll(&mut self) {
        while let Some(n) = self
            .controller
            .as_ref()
            .and_then(|c| c.events.try_recv().ok())
        {
            match n {
                Notice::Line(s) => self.record(s),
                Notice::Running => {
                    self.process = "Running".into();
                    self.retry = Some(Instant::now());
                }
                Notice::Stopped | Notice::Failed(_) => {
                    self.process = if let Notice::Failed(s) = n {
                        self.error = s.clone();
                        format!("Failed: {s}")
                    } else {
                        "Stopped".into()
                    };
                    self.record(self.process.clone());
                    self.controller = None;
                    self.retry = None;
                    self.connected = false;
                    self.models.clear();
                }
            }
        }
        if self.retry.is_some_and(|t| Instant::now() >= t) && !self.checking && self.job.is_none() {
            if !self.connected {
                self.refresh()
            }
            self.retry = Some(Instant::now() + Duration::from_secs(3))
        }
    }
    pub(super) fn runtime_window(&mut self, ctx: &Context) {
        let mut open = self.manager;
        Window::new("Runtime manager").open(&mut open).default_width(510.).show(ctx, |ui| {
            let kind = self.w.backend;
            if matches!(kind, Backend::Ollama | Backend::LlamaCpp) && self.connected && ui.button("Query server version").clicked() {
                let tx = self.tx.clone();
                let port = self.w.port;
                tokio::spawn(async move {
                    let info = async { Provider::connect(kind, port)?.info().await }.await;
                    let _ = tx.send(Event::Version(kind, port, info.unwrap_or_else(|e| format!("Version unavailable: {e}"))));
                });
            }
            if !self.version.is_empty() {
                ui.monospace(&self.version);
            }
            ui.horizontal(|ui| {
                ui.strong(kind.label());
                ui.label(&self.process);
                ui.label(if self.connected {
                    "Connected"
                } else if self.checking {
                    "Checking…"
                } else {
                    "Disconnected"
                });
            });
            ui.separator();
            let idle = !self.checking && self.job.is_none() && !self.studio.active() && !self.desk.busy() && !self.runner.busy();
            ui.add_enabled_ui(idle && self.controller.is_none(), |ui| {
                ui.horizontal(|ui| {
                    ui.monospace("127.0.0.1");
                    if ui.add(DragValue::new(&mut self.w.port).range(1..=65535)).changed() {
                        self.version.clear();
                        self.models.clear();
                        self.connected = false;
                        self.error.clear()
                    }
                });
                let p = &mut self.w.profiles[kind as usize];
                if kind != Backend::Compatible {
                    ui.label("Trusted executable path");
                    ui.horizontal(|ui| {
                        ui.add(TextEdit::singleline(&mut p.executable).desired_width(355.));
                        if ui.button("Detect").clicked() {
                            if let Some(path) = workbench_runtime::discover(kind) {
                                p.executable = path.display().to_string()
                            } else {
                                self.error = "Executable not found on PATH or in standard locations".into()
                            }
                        }
                    });
                    if kind == Backend::LlamaCpp {
                        ui.label("GGUF model path");
                        ui.add(TextEdit::singleline(&mut p.weights).desired_width(f32::INFINITY));
                        ui.horizontal(|ui| {
                            ui.label("Context (0 = model default)");
                            ui.add(DragValue::new(&mut p.context).range(0..=1048576));
                        });
                        option(ui, "GPU layers", &mut p.layers, 32, 0..=999, 1.);
                    }
                    if kind == Backend::Ollama {
                        ui.label("OLLAMA_MODELS directory (optional)");
                        ui.add(TextEdit::singleline(&mut p.directory).desired_width(f32::INFINITY));
                    }
                    ui.weak("Start runs the selected executable. Only use a trusted installation. Managed servers stop on workbench exit.");
                    if kind == Backend::LmStudio {
                        ui.weak("Uses lms server start / stop. The LM Studio daemon is managed separately.");
                    }
                    if ui
                        .add_enabled(!self.connected && !p.executable.is_empty(), Button::new("Start server"))
                        .clicked()
                    {
                        self.process = "Starting".into();
                        self.error.clear();
                        self.controller = Some(Controller::start(kind, self.w.port, p.clone()));
                    }
                } else {
                    ui.weak("Connect to a separately managed local server.");
                }
            });
            ui.horizontal(|ui| {
                if ui.add_enabled(idle, Button::new("Check connection")).clicked() {
                    self.refresh()
                }
                if let Some(c) = &self.controller
                    && ui.add_enabled(idle, Button::new("Stop managed server")).clicked()
                {
                    self.retry = None;
                    self.process = "Stopping".into();
                    c.stop();
                }
            });
            ui.weak("Inference connects only to loopback. Server network permissions are independent.");
            if !self.error.is_empty() {
                ui.colored_label(RED, &self.error);
            }
        });
        self.manager = open;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_preserves_history() {
        let mut w = Workspace::default();
        w.chats[0].draft = "compare".into();
        let mut other = w.chats[0].clone();
        other.model = "B".into();
        w.chats[0].start();
        let idx = w.split_chat(0, other);
        assert_ne!(
            w.dock.find_tab(&0).unwrap().1,
            w.dock.find_tab(&idx).unwrap().1
        );
        assert_eq!(w.chats[idx].draft, "compare");
        assert_eq!(w.chats[idx].model, "B");
    }
    #[test]
    fn legacy_settings() {
        let mut data = serde_json::to_value(Workspace::default()).unwrap();
        data.as_object_mut().unwrap().remove("backend");
        data["chats"][0].as_object_mut().unwrap().remove("tuning");
        let mut w: Workspace = serde_json::from_value(data).unwrap();
        assert_eq!(w.backend, Backend::Ollama);
        w.chats[0].tuning.limit = Some(42);
        w.profiles[1].layers = Some(12);
        let w: Workspace = serde_json::from_str(&serde_json::to_string(&w).unwrap()).unwrap();
        assert_eq!(w.chats[0].tuning.limit, Some(42));
        assert_eq!(w.profiles[1].layers, Some(12));
    }
    #[tokio::test]
    #[ignore = "Requires installed LM Studio and a stopped server"]
    async fn live_lms() {
        let exe = workbench_runtime::discover(Backend::LmStudio).unwrap();
        let c = Controller::start(
            Backend::LmStudio,
            1234,
            Profile {
                executable: exe.display().to_string(),
                ..Default::default()
            },
        );
        loop {
            match c.events.recv_timeout(Duration::from_secs(60)).unwrap() {
                Notice::Running => break,
                Notice::Line(_) => (),
                Notice::Failed(s) => panic!("{s}"),
                _ => panic!(),
            }
        }
        let models = Provider::connect(Backend::LmStudio, 1234)
            .unwrap()
            .models()
            .await;
        c.stop();
        loop {
            match c.events.recv_timeout(Duration::from_secs(30)).unwrap() {
                Notice::Stopped => break,
                Notice::Line(_) => (),
                Notice::Failed(s) => panic!("{s}"),
                _ => panic!(),
            }
        }
        let rows = models.unwrap();
        println!(
            "{} model IDs, {} native entries, {} chat candidates",
            rows.len(),
            rows.iter().filter(|m| m.native).count(),
            rows.iter().filter(|m| m.chat).count()
        );
    }
}

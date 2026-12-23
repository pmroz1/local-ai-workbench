use super::*;
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use workbench_models::Artifact;
#[derive(Default)]
pub struct Downloads {
    pub enabled: bool,
    repo: String,
    folder: String,
    files: Vec<Artifact>,
    queue: VecDeque<(Artifact, PathBuf)>,
    message: String,
    active: Option<Active>,
}
enum Completed {
    List(Vec<Artifact>),
    File(PathBuf, u64),
}
struct Active {
    label: String,
    bytes: u64,
    count: Arc<AtomicU64>,
    task: tokio::task::JoinHandle<()>,
    result: mpsc::Receiver<anyhow::Result<Completed>>,
}
impl Drop for Active {
    fn drop(&mut self) {
        self.task.abort()
    }
}
impl Downloads {
    fn launch(
        &mut self,
        label: String,
        bytes: u64,
        work: impl FnOnce(
            Arc<AtomicU64>,
        )
            -> std::pin::Pin<Box<dyn Future<Output = anyhow::Result<Completed>> + Send>>,
    ) {
        let (tx, result) = mpsc::channel();
        let count = Arc::new(AtomicU64::new(0));
        let future = work(count.clone());
        let task = tokio::spawn(async move {
            let _ = tx.send(future.await);
        });
        self.active = Some(Active {
            label,
            bytes,
            count,
            task,
            result,
        })
    }
    pub fn tick(&mut self) -> Option<(String, u64)> {
        if !self.enabled {
            return None;
        }
        let mut saved = None;
        if let Some(result) = self.active.as_ref().and_then(|a| a.result.try_recv().ok()) {
            self.active.take();
            match result {
                Ok(Completed::List(files)) => {
                    self.files = files;
                    self.message = format!("{} verified metadata entries", self.files.len())
                }
                Ok(Completed::File(path, n)) => {
                    self.message = format!("Verified {}", path.display());
                    saved = Some((path.display().to_string(), n))
                }
                Err(e) => self.message = format!("Repository error: {e:#}"),
            }
        }
        if self.active.is_none()
            && let Some((file, folder)) = self.queue.pop_front()
        {
            self.launch(file.name.clone(), file.bytes, |count| {
                Box::pin(async move {
                    let n = file.bytes;
                    Ok(Completed::File(file.download(folder, count).await?, n))
                })
            });
        }
        saved
    }
    pub fn ui(&mut self, ui: &mut Ui) {
        if ui
            .checkbox(
                &mut self.enabled,
                "Allow Hugging Face HTTPS for this session",
            )
            .changed()
            && !self.enabled
        {
            self.active.take();
            self.queue.clear();
            self.files.clear();
            self.message.clear();
        }
        ui.weak("Only repository and file identifiers leave the client. Disabling access cancels the queue.");
        if !self.enabled {
            return;
        }
        ui.horizontal(|ui| {
            ui.add(TextEdit::singleline(&mut self.repo).hint_text("owner/repository"));
            if ui
                .add_enabled(self.active.is_none(), Button::new("List public weights"))
                .clicked()
            {
                let repo = self.repo.trim().to_owned();
                self.files.clear();
                self.launch(repo.clone(), 0, |_| {
                    Box::pin(
                        async move { Ok(Completed::List(workbench_models::list(repo).await?)) },
                    )
                });
            }
        });
        ui.add(
            TextEdit::singleline(&mut self.folder)
                .desired_width(f32::INFINITY)
                .hint_text("Existing absolute download directory"),
        );
        ui.label(&self.message);
        if let Some(a) = &self.active {
            ui.label(&a.label);
            if a.bytes > 0 {
                ui.add(
                    ProgressBar::new(a.count.load(Ordering::Relaxed) as f32 / a.bytes as f32)
                        .show_percentage(),
                );
            }
            if ui.button("Cancel current").clicked() {
                self.active.take();
                self.message = "Cancelled".into()
            }
        }
        let mut remove = None;
        for (i, (f, _)) in self.queue.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(format!("Queued   {}", f.name));
                if ui.small_button("Remove").clicked() {
                    remove = Some(i)
                }
            });
        }
        if let Some(i) = remove {
            self.queue.remove(i);
        }
        ui.weak("Estimated weight memory excludes context and runtime overhead. Check the model license before downloading.");
        for f in &self.files {
            ui.label(format!("{}/{}", f.repo, f.name));
            ui.horizontal(|ui| {
                let mib = f.bytes as f64 / 1048576.;
                ui.monospace(format!("{mib:.1} MiB download   ~{mib:.1} MiB weights"));
                let folder = PathBuf::from(&self.folder);
                if ui
                    .add_enabled(folder.is_absolute(), Button::new("Queue download"))
                    .clicked()
                {
                    self.queue.push_back((f.clone(), folder))
                }
            });
        }
    }
}

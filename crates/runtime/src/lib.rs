use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};
use workbench_core::Backend;

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub executable: String,
    pub weights: String,
    pub directory: String,
    pub context: u32,
    pub layers: Option<u32>,
}
pub fn discover(kind: Backend) -> Option<PathBuf> {
    let name = match kind {
        Backend::Ollama => "ollama",
        Backend::LlamaCpp => "llama-server",
        Backend::LmStudio => "lms",
        _ => return None,
    };
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let mut dirs: Vec<_> =
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect();
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        dirs.push(PathBuf::from(home).join(".lmstudio/bin"))
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("Programs/Ollama"))
    }
    dirs.into_iter()
        .filter(|d| d.is_absolute())
        .map(|d| d.join(&file))
        .find(|p| p.is_file())
}
pub enum Notice {
    Line(String),
    Running,
    Stopped,
    Failed(String),
}
pub struct Controller {
    pub events: mpsc::Receiver<Notice>,
    stop: mpsc::Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Controller {
    pub fn start(kind: Backend, port: u16, profile: Profile) -> Self {
        let (tx, events) = mpsc::sync_channel(256);
        let (stop, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let result = run(kind, port, profile, &tx, rx);
            let _ = tx.send(match result {
                Ok(()) => Notice::Stopped,
                Err(e) => Notice::Failed(format!("{e:#}")),
            });
        });
        Self {
            events,
            stop,
            worker: Some(worker),
        }
    }
    pub fn stop(&self) {
        let _ = self.stop.send(());
    }
}
impl Drop for Controller {
    fn drop(&mut self) {
        self.stop();
        if let Some(worker) = self.worker.take() {
            while !worker.is_finished() {
                let _ = self.events.recv_timeout(Duration::from_millis(50));
            }
            let _ = worker.join();
        }
    }
}
fn pipe(r: impl Read + Send + 'static, tx: mpsc::SyncSender<Notice>) {
    thread::spawn(move || {
        for s in BufReader::new(r).lines().map_while(Result::ok) {
            let _ = tx.try_send(Notice::Line(s.chars().take(1000).collect()));
        }
    });
}
fn command(path: &str) -> Command {
    let mut c = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x08000000);
    }
    c.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}
fn server_status(exe: &str) -> Result<serde_json::Value> {
    let output = command(exe).args(["server", "status", "--json"]).output()?;
    ensure!(output.status.success(), "LM Studio status check failed");
    Ok(serde_json::from_slice(&output.stdout)?)
}
fn run(
    kind: Backend,
    port: u16,
    p: Profile,
    tx: &mpsc::SyncSender<Notice>,
    stop: mpsc::Receiver<()>,
) -> Result<()> {
    let path = Path::new(&p.executable);
    ensure!(
        path.is_absolute() && path.is_file(),
        "Select an absolute executable path"
    );
    #[cfg(windows)]
    ensure!(
        path.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("exe")),
        "Select an .exe file"
    );
    ensure!(port != 0, "Invalid port");
    drop(std::net::TcpListener::bind(("127.0.0.1", port)).context("Local port in use")?);
    let mut cmd = command(&p.executable);
    match kind {
        Backend::Ollama => {
            cmd.arg("serve")
                .env("OLLAMA_HOST", format!("127.0.0.1:{port}"))
                .env("OLLAMA_NO_CLOUD", "1");
            if !p.directory.is_empty() {
                ensure!(Path::new(&p.directory).is_dir(), "Model directory missing");
                cmd.env("OLLAMA_MODELS", p.directory);
            }
        }
        Backend::LlamaCpp => {
            let file = Path::new(&p.weights);
            ensure!(
                file.is_absolute() && file.is_file() && p.weights.to_lowercase().ends_with(".gguf"),
                "Choose an existing GGUF file"
            );
            cmd.args([
                "--host",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "-m",
                &p.weights,
            ]);
            if p.context > 0 {
                cmd.arg("-c").arg(p.context.to_string());
            }
            if let Some(n) = p.layers {
                cmd.arg("-ngl").arg(n.to_string());
            }
        }
        Backend::LmStudio => {
            ensure!(
                server_status(&p.executable)?["running"] == false,
                "LM Studio server already running"
            );
            cmd.args([
                "server",
                "start",
                "--bind",
                "127.0.0.1",
                "--port",
                &port.to_string(),
            ]);
        }
        _ => anyhow::bail!("External server only"),
    }
    let mut child = cmd.spawn().context("Start failed")?;
    pipe(child.stdout.take().unwrap(), tx.clone());
    pipe(child.stderr.take().unwrap(), tx.clone());
    if kind == Backend::LmStudio {
        ensure!(child.wait()?.success(), "lms server start failed");
        let _ = tx.send(Notice::Running);
        let _ = stop.recv();
        let state = server_status(&p.executable)?;
        ensure!(
            state["running"] == true && state["port"] == port,
            "Server changed, skipping stop"
        );
        let status = command(&p.executable).args(["server", "stop"]).output()?;
        ensure!(
            status.status.success(),
            "lms stop failed: {}",
            String::from_utf8_lossy(&status.stderr)
        );
        return Ok(());
    }
    let _ = tx.send(Notice::Running);
    loop {
        if let Some(status) = child.try_wait()? {
            anyhow::bail!("Runtime exited ({status})")
        }
        if stop.recv_timeout(Duration::from_millis(150)).is_ok() {
            child.kill()?;
            child.wait()?;
            return Ok(());
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_busy_port() {
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let c = Controller::start(
            Backend::Ollama,
            socket.local_addr().unwrap().port(),
            Profile {
                executable: std::env::current_exe().unwrap().display().to_string(),
                ..Default::default()
            },
        );
        assert!(matches!(c.events.recv().unwrap(),Notice::Failed(s) if s.contains("port in use")));
    }
    #[test]
    fn missing_executable() {
        let c = Controller::start(Backend::LlamaCpp, 8080, Profile::default());
        assert!(matches!(c.events.recv().unwrap(), Notice::Failed(_)))
    }
}

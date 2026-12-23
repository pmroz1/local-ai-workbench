use super::*;
use anyhow::bail;
use reqwest::{Client, multipart};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use workbench_generation::read_bounded;
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Speech {
    pub port: u16,
    pub model: String,
    pub language: String,
    pub whisper_cpp: bool,
    pub tts_port: u16,
    pub tts_model: String,
    pub voice: String,
    pub windows: bool,
    pub desktop_voice: String,
    pub rate: i32,
}
impl Default for Speech {
    fn default() -> Self {
        Self {
            port: 8081,
            model: "whisper-1".into(),
            language: String::new(),
            whisper_cpp: false,
            tts_port: 8880,
            tts_model: "tts-1".into(),
            voice: "alloy".into(),
            windows: cfg!(windows),
            desktop_voice: String::new(),
            rate: 0,
        }
    }
}
fn client() -> Result<Client> {
    Ok(Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(900))
        .build()?)
}
async fn response(mut r: reqwest::Response, cap: usize) -> Result<Vec<u8>> {
    let mut data = vec![];
    let status = r.status();
    while let Some(chunk) = r.chunk().await? {
        ensure!(data.len() + chunk.len() <= cap, "Speech response too large");
        data.extend_from_slice(&chunk)
    }
    if !status.is_success() {
        bail!(
            "Speech server HTTP {status}: {}",
            String::from_utf8_lossy(&data)
                .chars()
                .take(400)
                .collect::<String>()
        )
    }
    Ok(data)
}
fn wave(data: &[u8]) -> bool {
    data.len() > 44 && data.starts_with(b"RIFF") && &data[8..12] == b"WAVE"
}
impl Speech {
    pub async fn transcribe(&self, path: PathBuf) -> Result<String> {
        ensure!(path.is_absolute(), "Enter an absolute audio path");
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        ensure!(
            matches!(
                ext.as_str(),
                "wav" | "mp3" | "mp4" | "m4a" | "flac" | "ogg" | "webm" | "aac"
            ),
            "Choose WAV, MP3, FLAC, M4A, AAC, OGG, MP4 or WebM"
        );
        let bytes =
            tokio::task::spawn_blocking(move || read_bounded(&path, 128 * 1024 * 1024)).await??;
        ensure!(!bytes.is_empty(), "Empty audio file");
        let mut form = multipart::Form::new()
            .part(
                "file",
                multipart::Part::bytes(bytes).file_name(format!("speech.{ext}")),
            )
            .text("response_format", "json");
        let route = if self.whisper_cpp {
            "/inference"
        } else {
            form = form.text("model", self.model.clone());
            "/v1/audio/transcriptions"
        };
        if !self.language.trim().is_empty() {
            form = form.text("language", self.language.trim().to_owned())
        }
        let res = client()?
            .post(format!("http://127.0.0.1:{}{route}", self.port))
            .multipart(form)
            .send()
            .await?;
        let v: serde_json::Value = serde_json::from_slice(&response(res, 8 * 1024 * 1024).await?)?;
        Ok(v["text"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .context("No speech text returned")?
            .to_owned())
    }
    pub async fn speak(&self, text: &str, dir: &Path) -> Result<PathBuf> {
        ensure!(
            !text.trim().is_empty() && text.len() <= 65536,
            "Enter up to 64 KiB of speech text"
        );
        let path = new_asset(dir, "wav")?;
        let data = if self.windows {
            self.desktop(text, dir).await?
        } else {
            let res = client()?
                .post(format!("http://127.0.0.1:{}/v1/audio/speech", self.tts_port))
                .json(&serde_json::json!({"model":self.tts_model,"voice":self.voice,"input":text,"response_format":"wav"}))
                .send()
                .await?;
            response(res, 128 * 1024 * 1024).await?
        };
        ensure!(wave(&data), "Speech engine did not return WAV audio");
        write_new(&path, &data)?;
        Ok(path)
    }
    #[cfg(not(windows))]
    async fn desktop(&self, _: &str, _: &Path) -> Result<Vec<u8>> {
        bail!("Choose a local speech endpoint on this platform")
    }
    #[cfg(windows)]
    async fn desktop(&self, text: &str, dir: &Path) -> Result<Vec<u8>> {
        use std::process::Stdio;
        use tokio::io::AsyncWriteExt;
        // The command is fixed. Speech is read from stdin and never interpreted as script.
        let shell =
            PathBuf::from(std::env::var_os("SystemRoot").context("Missing Windows directory")?)
                .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let tmp = tempfile::tempdir_in(dir)?;
        let out = tmp.path().join("speech.wav");
        let script = r#"$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Speech
$s=New-Object System.Speech.Synthesis.SpeechSynthesizer
try {
 if ($env:WB_VOICE) { $s.SelectVoice($env:WB_VOICE) }
 $s.Rate=[int]$env:WB_RATE
 $s.SetOutputToWaveFile($env:WB_WAV)
 $reader=New-Object System.IO.StreamReader([Console]::OpenStandardInput(),[Text.Encoding]::UTF8)
 $s.Speak($reader.ReadToEnd())
} finally { $s.Dispose() }"#;
        let mut child = command(&shell)
            .args(["-NonInteractive", "-NoProfile", "-Command", script])
            .env("WB_WAV", &out)
            .env("WB_VOICE", &self.desktop_voice)
            .env("WB_RATE", self.rate.clamp(-10, 10).to_string())
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().context("Speech input unavailable")?;
        input.write_all(text.as_bytes()).await?;
        drop(input);
        let result =
            tokio::time::timeout(Duration::from_secs(300), child.wait_with_output()).await??;
        ensure!(
            result.status.success(),
            "Windows speech failed: {}",
            String::from_utf8_lossy(&result.stderr)
                .chars()
                .take(500)
                .collect::<String>()
        );
        read_bounded(&out, 128 * 1024 * 1024)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "Requires an installed Windows desktop voice"]
    async fn live_voice() -> Result<()> {
        let d = tempfile::tempdir()?;
        let path = Speech::default()
            .speak("Local speech test. One two three.", d.path())
            .await?;
        let data = std::fs::read(path)?;
        assert!(wave(&data) && data.len() > 1000 && data[44..].iter().any(|b| *b != 0));
        println!("{} bytes of speech", data.len());
        Ok(())
    }
    #[tokio::test]
    async fn speech_protocols() -> Result<()> {
        use std::{
            io::{Read, Write},
            net::TcpListener,
        };
        let socket = TcpListener::bind("127.0.0.1:0")?;
        let port = socket.local_addr()?.port();
        let mut speech = Speech {
            port,
            tts_port: port,
            windows: false,
            ..Default::default()
        };
        let server = std::thread::spawn(move || {
            for route in ["/v1/audio/transcriptions", "/inference", "/v1/audio/speech"] {
                let (mut stream, _) = socket.accept().unwrap();
                let mut buf = vec![];
                while !buf.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    buf.push(byte[0]);
                }
                let header = String::from_utf8(buf).unwrap().to_lowercase();
                assert!(header.starts_with(&format!("post {route} ")));
                let size = header
                    .lines()
                    .find_map(|s| s.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                let mut body = vec![0; size];
                stream.read_exact(&mut body).unwrap();
                assert!(!String::from_utf8_lossy(&body).contains("private-name"));
                let data = if route.ends_with("speech") {
                    b"invalid".as_slice()
                } else {
                    br#"{"text":"fixture"}"#
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    data.len()
                )
                .unwrap();
                stream.write_all(data).unwrap();
            }
        });
        let d = tempfile::tempdir()?;
        let f = d.path().join("private-name.wav");
        std::fs::write(&f, b"fixture")?;
        for cpp in [false, true] {
            speech.whisper_cpp = cpp;
            assert_eq!(speech.transcribe(f.clone()).await?, "fixture");
        }
        assert!(speech.speak("Hello", d.path()).await.is_err());
        server.join().unwrap();
        Ok(())
    }
}

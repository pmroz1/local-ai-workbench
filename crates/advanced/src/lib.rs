//! Offline media and supervised workflows.
pub mod audio;
use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};
use tokio::process::Command;
use uuid::Uuid;

pub fn new_asset(dir: &Path, extension: &str) -> Result<PathBuf> {
    ensure!(
        matches!(extension, "wav" | "txt" | "md"),
        "Invalid asset format"
    );
    std::fs::create_dir_all(dir)?;
    Ok(dir.join(format!("{}.{}", Uuid::new_v4(), extension)))
}
pub fn export(input: &Path, destination: &Path) -> Result<()> {
    ensure!(
        destination.is_absolute()
            && destination.extension().is_some()
            && destination.extension() == input.extension(),
        "Use an absolute destination with the original extension"
    );
    let mut file = std::fs::File::open(input)?;
    ensure!(file.metadata()?.is_file(), "Expected a regular file");
    let mut temp =
        tempfile::NamedTempFile::new_in(destination.parent().context("Missing directory")?)?;
    std::io::copy(&mut file, &mut temp)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(destination)
        .context("Cannot export. Check permissions and choose a new filename.")?;
    Ok(())
}
pub fn write_new(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().context("No output directory")?)?;
    temp.write_all(data)?;
    temp.persist_noclobber(path)?;
    Ok(())
}
pub fn tool(name: &str) -> Result<PathBuf> {
    ensure!(matches!(name, "ffplay" | "ffmpeg"), "Unsupported helper");
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .map(|p| p.join(&file))
        .find(|p| p.is_file())
        .with_context(|| format!("Install {name} and add it to PATH"))
}
pub fn command(path: &Path) -> Command {
    let mut c = Command::new(path);
    #[cfg(windows)]
    c.creation_flags(0x08000000);
    c.kill_on_drop(true).stdin(std::process::Stdio::null());
    c
}
pub async fn play(path: &Path, video: bool) -> Result<()> {
    ensure!(
        path.is_absolute() && path.is_file(),
        "Choose an existing local file"
    );
    let mut cmd = command(&tool("ffplay")?);
    cmd.args([
        "-loglevel",
        "error",
        "-autoexit",
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
        "wav,mp3,flac,ogg,mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,gif,avi,aac",
    ]);
    if !video {
        cmd.arg("-nodisp");
    }
    let result = cmd.arg("-i").arg(path).output().await?;
    ensure!(
        result.status.success(),
        "Playback failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}
#[test]
fn export_is_exclusive() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let src = dir.path().join("a.txt");
    let dest = dir.path().join("b.txt");
    write_new(&src, b"hello")?;
    export(&src, &dest)?;
    assert!(export(&src, &dest).is_err());
    assert!(export(&src, &dir.path().join("b.exe")).is_err());
    assert_eq!(std::fs::read(dest)?, b"hello");
    Ok(())
}
pub mod workflow;

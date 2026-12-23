use super::*;
use tokio::sync::{oneshot, watch};
#[tokio::test]
#[ignore = "Requires isolated CPU ComfyUI on port 18188"]
async fn live_comfy() -> Result<()> {
    let c = Comfy::local(18188)?;
    let catalog = c.discover().await?;
    ensure!(!catalog.samplers.is_empty(), "No samplers");
    let dir = tempfile::tempdir()?;
    let mut graph = json!({"1":{"class_type":"EmptyImage","inputs":{"width":128,"height":96,"batch_size":2,"color":32974}},"2":{"class_type":"SaveImage","inputs":{"images":["1",0],"filename_prefix":"WorkbenchTest"}}});
    for i in 0..2 {
        let (tx, rx) = watch::channel(Progress::default());
        let (_keep, stop) = oneshot::channel();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            c.run(graph.clone(), dir.path().to_owned(), tx, stop),
        )
        .await??;
        let Outcome::Saved(files) = result else {
            anyhow::bail!("Cancelled")
        };
        ensure!(!rx.borrow().prompt.is_empty(), "No ID");
        assert_eq!(files.len(), if i == 0 { 2 } else { 1 });
        let file = asset(dir.path(), &files[0])?;
        let dim = image::image_dimensions(&file)?;
        assert_eq!(dim, if i == 0 { (128, 96) } else { (256, 192) });
        if i == 0 {
            let id = rx.borrow().prompt.clone();
            let Outcome::Saved(recovered) = c.recover(&id, dir.path()).await? else {
                anyhow::bail!("No recovered files")
            };
            assert_eq!(recovered.len(), 2);
            assert_eq!(
                std::fs::read(&file)?,
                std::fs::read(asset(dir.path(), &recovered[0])?)?
            );
            let input = c.upload(file).await?;
            graph = Draft {
                mode: Mode::Upscale,
                input,
                ..Default::default()
            }
            .graph()?;
        }
    }
    Ok(())
}
#[test]
fn rejects_path_traversal() {
    for s in ["../secret.png", "C:/secret.png", "/a.png", "a\\b.png"] {
        assert!(asset(std::path::Path::new("."), s).is_err())
    }
    assert!(resized(b"invalid", 64).is_err());
}
#[tokio::test]
async fn cancel_scoped() -> Result<()> {
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let c = Comfy::local(listener.local_addr()?.port())?;
    let server = std::thread::spawn(move || {
        for (path, response) in [
            ("post /queue", ""),
            ("get /queue", r#"{"queue_running":[[1,"other"]]}"#),
            ("post /queue", ""),
            ("get /queue", r#"{"queue_running":[[2,"ours"]]}"#),
            ("post /interrupt", ""),
            ("get /queue", r#"{"queue_running":[]}"#),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            while !buf.ends_with(b"\r\n\r\n") {
                let mut b = [0];
                stream.read_exact(&mut b).unwrap();
                buf.push(b[0])
            }
            let headers = String::from_utf8(buf).unwrap().to_lowercase();
            assert!(headers.starts_with(path));
            if path.starts_with("post") {
                let size = headers
                    .lines()
                    .find_map(|s| s.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                let mut body = vec![0; size];
                stream.read_exact(&mut body).unwrap();
                assert_eq!(
                    serde_json::from_slice::<Value>(&body).unwrap(),
                    if path.ends_with("queue") {
                        json!({"delete":["ours"]})
                    } else {
                        json!({"prompt_id":"ours"})
                    }
                );
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{response}",
                response.len()
            )
            .unwrap();
        }
    });
    c.cancel("ours").await?;
    c.cancel("ours").await?;
    server.join().unwrap();
    Ok(())
}

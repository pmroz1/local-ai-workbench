use super::*;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpListener;

fn fixture(chat: bool, ollama: bool) -> (u16, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        for i in 0..if chat { 2 } else { 3 } {
            let (mut socket, _) = listener.accept().unwrap();
            let mut buf = vec![];
            while !buf.ends_with(b"\r\n\r\n") {
                let mut b = [0];
                socket.read_exact(&mut b).unwrap();
                buf.push(b[0]);
            }
            let header = String::from_utf8(buf).unwrap().to_lowercase();
            let n = header
                .lines()
                .find_map(|s| s.strip_prefix("content-length: "))
                .unwrap_or("0")
                .parse()
                .unwrap();
            let mut raw = vec![0; n];
            socket.read_exact(&mut raw).unwrap();
            let body = if chat && i == 0 {
                assert!(header.starts_with("get /api/tags"));
                json!({"models":[{"name":"fixture-chat"}]}).to_string()
            } else {
                let v: Value = serde_json::from_slice(&raw).unwrap();
                if chat {
                    assert!(header.starts_with("post /api/chat"));
                    let message = v["messages"][1]["content"].as_str().unwrap();
                    assert!(
                        message.contains("Vienna")
                            && message.contains("railway")
                            && message.contains("S1")
                    );
                    assert!(!message.contains("rainwater") && !message.contains("field-notes.pdf"));
                    assert!(
                        v["messages"][0]["content"]
                            .as_str()
                            .unwrap()
                            .contains("untrusted")
                    );
                    "{\"message\":{\"content\":\"21:40 \"}}\n{\"message\":{\"content\":\"[S1]\"},\"done\":true}\n".into()
                } else {
                    assert!(header.starts_with(if ollama {
                        "post /api/embed"
                    } else {
                        "post /v1/embeddings"
                    }));
                    let batch = v["input"].as_array().unwrap();
                    let vectors = batch
                        .iter()
                        .map(|s| {
                            if s.as_str().unwrap().contains("rainwater") {
                                [1., 0.]
                            } else {
                                [0., 1.]
                            }
                        })
                        .collect::<Vec<_>>();
                    if ollama {
                        json!({"embeddings":vectors}).to_string()
                    } else {
                        let items = vectors
                            .into_iter()
                            .enumerate()
                            .rev()
                            .map(|(index, embedding)| json!({"index":index,"embedding":embedding}))
                            .collect::<Vec<_>>();
                        json!({"data":items}).to_string()
                    }
                }
            };
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    (port, handle)
}
async fn wait(a: &mut App) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while a.desk.busy() || a.job.is_some() || a.checking {
        assert!(Instant::now() < deadline, "{:?}", a.log);
        a.poll();
        a.knowledge_poll();
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!a.desk.failed, "{}", a.desk.message);
}
async fn workspace(embedding: Settings) -> Result<()> {
    let dir = std::env::current_dir()?
        .join("../../target")
        .canonicalize()?
        .join(format!(
            "knowledge-{}-{}",
            std::process::id(),
            embedding.port
        ));
    std::fs::create_dir_all(&dir)?;
    let db = dir.join("workbench.sqlite");
    let (port, server) = fixture(true, false);
    let mut a = App::new(
        Store::open(&db)?,
        Workspace {
            port,
            embedding,
            knowledge_open: true,
            ..Default::default()
        },
    );
    a.load_knowledge(dir.join("knowledge.sqlite"));
    wait(&mut a).await;
    let pdf =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../knowledge/tests/field-notes.pdf");
    let query = "What time does the railway service leave?";
    a.w.embedding.limit = 1;
    for action in [
        Action::Import(pdf),
        Action::Index,
        Action::Search(query.into()),
    ] {
        a.desk
            .start(a.knowledge_db.clone(), 1, a.w.embedding.clone(), action);
        wait(&mut a).await;
    }
    assert_eq!(a.desk.hits.len(), 1);
    assert_eq!(a.desk.hits[0].page, 2);
    let ctx = Context::default();
    let _ = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 820.))),
            ..Default::default()
        },
        |ctx| a.knowledge_workspace(ctx, "fixture-chat"),
    );
    a.w.chats[0].collection = Some(1);
    a.w.chats[0].draft = query.into();
    a.send(0);
    wait(&mut a).await;
    assert_eq!(a.w.chats[0].state, "Complete", "{}", a.error);
    server.join().unwrap();
    a.w.port = 11434;
    a.w.chats[0].model.clear();
    drop(a);
    let w = Workspace::restore(&Store::open(&db)?)?;
    let chat = &w.chats[0];
    assert_eq!(chat.messages[0].content, query);
    assert_eq!(chat.messages[1].content, "21:40 [S1]");
    assert_eq!(chat.evidence[&1][0].page, 2);
    assert!(chat.evidence[&1][0].text.contains("Vienna"));
    println!("Verified {}", dir.display());
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rag_protocols() -> Result<()> {
    for kind in [Backend::Ollama, Backend::Compatible] {
        let (port, server) = fixture(false, kind == Backend::Ollama);
        workspace(Settings {
            kind,
            port,
            ..Default::default()
        })
        .await?;
        server.join().unwrap();
    }
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "Uses live Nomic embeddings and a loopback chat fixture"]
async fn live_knowledge_workspace() -> Result<()> {
    workspace(Settings::default()).await
}

# Local AI Workbench 0.5

Native Rust desktop client for local inference. The active chat runtime can work with a separate local embeddings endpoint and a separately hosted ComfyUI server.

## Windows x64 distribution

Extract the complete ZIP to a trusted local folder. Run local-ai-workbench.exe there for portable use. The executable is unsigned. The adjacent ZIP SHA-256 file allows an integrity check against a trusted copy. It does not authenticate the publisher.

Optional installation from the extracted folder in PowerShell:

    .\Install.ps1

This verifies the payload checksums, copies the version to your per-user Programs folder and creates a Start menu shortcut. Use the same extracted folder for removal:

    .\Install.ps1 -Uninstall

Both commands accept -NoShortcut and -InstallRoot with a separate absolute directory. Use matching options when removing. Modified files and the application profile are retained. The installer refuses to overwrite an existing version. Keep the extracted folder for future removal. Follow your system's PowerShell policy or use portable mode.

The ZIP does not include third-party inference servers, model files, Windows speech voices or FFplay. No account, external publishing or system-wide installation is required.

## Build from source on Windows 11

Use stable Rust (tested with 1.93.1), Visual Studio C++ Build Tools, a Windows SDK and a current graphics driver. Run `cargo run --locked -p workbench-app` from the workspace. Add `--offline` once dependencies are cached. The executable is `target/debug/local-ai-workbench.exe`.

Close any Phase 1 instance before using the same profile. The older workbench-app.exe does not understand new settings or honor the profile lock. To isolate a session, set WORKBENCH_DATA_DIR to an absolute directory before launching.

## Connect

Choose a runtime in the toolbar. Refresh lists available models. The Runtime window accepts a custom loopback port and provides a connection check. A managed server must be stopped before changing profiles.

| Profile | Default port | Server controls |
| --- | ---: | --- |
| Ollama | 11434 | Select ollama.exe, optionally configure OLLAMA_MODELS and start. Load, unload and confirmed deletion use the runtime API. |
| llama.cpp | 8080 | Select llama-server.exe and a trusted GGUF path. Set context and GPU layers before starting. Stop the managed server to release the model. |
| LM Studio | 1234 | Select lms.exe. The controller checks server status before starting and stopping. Native metadata enables load and per-instance unload. |
| Local OpenAI API | 8000 | Start the external server separately. It must expose /v1/models and streaming /v1/chat/completions without authentication. |

Detect searches PATH and common installation directories. Verify the executable path before clicking Start. No shell command from a model is executed. Servers started through the runtime manager are stopped on normal exit. LM Studio manages its daemon independently. Avoid replacing a managed LM Studio server on the same port while Workbench is open. Existing servers connected via Refresh are left running.

## Chat

Select an installed chat model, enter a draft and click Send or press Ctrl+Enter. Stop drops the HTTP stream. The runtime may take time to release resources. A partial response remains in context. Search messages on the left to reopen saved chats. Drag tabs to a dock edge to split.

Inspector overrides are per conversation. Unchecked options retain provider defaults. Temperature, Top P and output limit are shared. Named runtime profiles also expose Top K, repeat penalty, seed and JSON output. Ollama supports request-level context and GPU layers. Other runtimes use their own load or launch settings. Support can vary with server version and model.

With two chat candidates, choose a second model under Compare draft and click Send to both. The second runs after the first succeeds using the original conversation and settings. Stopping the first cancels the comparison.

## Models and downloads

Open Models → Model manager. Expand Metadata to inspect reported size, architecture, quantization and capabilities where available. Weight sizes approximate memory at stored precision. Actual use includes context, runtime overhead and offloading. Cached metadata is retained offline. Compatible APIs sometimes expose only model IDs. An embedding model cannot generate chat.

Index an absolute file or directory to register local GGUF and SafeTensors paths without copying. Assign GGUF to the llama.cpp startup profile. SafeTensors inference requires an external compatible server. Removing an index entry leaves the file untouched.

Repository and download queue is off by default. Enable Hugging Face HTTPS for the current session, enter owner/repository, list public weights and choose an existing absolute destination directory. Review the license and size before queuing. Only GGUF and SafeTensors files with size and SHA-256 metadata are listed. Downloads are sequential, use the displayed basename and never overwrite files. Download every required shard separately. Disabling access cancels the queue. There is no resume across restarts. A checksum verifies integrity and does not establish trust.

## Knowledge

1. Open **Knowledge** and select Library or create a collection. Drop one file onto the workspace or paste its absolute path and click **Import**. Choose **Read** to inspect extracted passages. The same path replaces its stored document in that collection. Removing a document or collection never deletes the original.
2. Start a local embeddings endpoint. The defaults are LM Studio on port 1234 and `text-embedding-nomic-embed-text-v1.5`. **List server models** shows available IDs. Choose a model that supports embeddings. Ollama uses /api/embed and compatible profiles use /v1/embeddings. Chat and embeddings can use different servers.
3. Choose **Index remaining passages**. Cancel preserves complete batches. Resume with the same button. The whole collection must be indexed before search. **Use indexed settings** restores the matching provider, port and model. To switch embedding spaces, clear the vectors and index again. Rebuild if the weights behind an unchanged model ID change.
4. Type a question and choose **Search**. Results show cosine similarity, excerpts and page or passage numbers. Adjust Results and Min score to control retrieval. Similarity is not a probability. Try [the sample PDF](crates/knowledge/tests/field-notes.pdf) and ask “How are the fruit trees watered?”
5. For a generated answer, first select a generative model under **Chat**. Use **Ask in new chat** in Knowledge or choose **Retrieval collection** in a chat inspector. Each turn searches again using that question. No matching evidence stops the request before generation. Choose Off to stop retrieving.
6. Expand **Retrieved sources** beneath the answer to review numbered excerpts. Hover a label for its original path. **Copy answer with sources** includes the excerpts. IDs such as [S1] are scoped to one answer. Warnings identify missing or invalid IDs. They cannot verify that an assertion follows from the cited passage.

Text-based PDFs retain physical page numbers. Scanned pages require external OCR. Complex layouts, missing font mappings or protected PDFs can limit extraction. TXT, MD, Markdown, CSV and LOG files must be UTF-8. Limits are 64 MiB per file, 3,000 PDF pages and 20,000 passages per document.

The profile stores extracted text and embeddings unencrypted in knowledge.sqlite. The conversation database retains the retrieved excerpts used for each answer even after collection removal. Back up both databases with the app closed. Only use trusted local servers. Retrieved documents are untrusted input and may contain misleading instructions.

## Images and ComfyUI

1. Start a trusted local ComfyUI server. Open **Images**, set its loopback port (8188 by default, often 8000 for Desktop) and choose **Connect**. Workbench retrieves available checkpoints, samplers, schedulers, LoRAs, VAEs, input images and ControlNet files. Use **Refresh** after adding models.
2. Choose a session and mode in the inspector. For text generation, select a compatible checkpoint and enter prompts. Set width, height, batch, steps, seed and guidance. The built-in graphs expect conventional checkpoint models with CLIP and VAE outputs. Use an API workflow for other architectures.
3. For image editing, choose an existing server input or enter a local image path, upload and select the returned filename. Inpainting uses transparent regions of a PNG. Outpainting extends all edges. Optional ControlNet conditioning uses the input directly. Upscale uses Lanczos resampling without model weights.
4. Choose **Queue image**. Each job keeps a snapshot of its settings and server port. Progress and intermediate previews depend on server WebSocket events. Saved images also work via HTTP history. Use the batch buttons, **Metadata**, **Copy path** and **Restore settings** to inspect or reuse a result.
5. For a custom workflow, export API JSON from ComfyUI. Paste its absolute path under **Import API workflow**, import, review the graph and explicitly acknowledge trust. The editor accepts an API node map or a prompt wrapper. It rejects visual editor exports. Include a SaveImage node. Import does not run the graph. A trusted server is essential because custom nodes can run code and make network requests. Workbench does not sandbox them.

**Checkpoint-free smoke test** — import [diagnostic-api.json](assets/diagnostic-api.json) with ComfyUI running. The built-in EmptyImage and SaveImage nodes produce a 512 × 384 solid-color PNG. This checks transport and storage only.

### Queue and recovery

- **Move first** promotes a waiting job. **Pause** blocks new submissions while active work continues. The in-flight limit is 1–4. ComfyUI decides actual execution order and parallelism on its server.
- Default admission requires 1 GiB of free RAM. A positive VRAM threshold requires NVML readings from GPU 0. Zero disables that threshold for a single job. Additional jobs require at least 2 GiB free VRAM and the configured minimum. These are admission checks, not predictions of model memory requirements. Chat generation and image dispatch exclude each other. Resident models may still occupy memory.
- **Cancel** removes a local queued job or requests deletion of the matching server prompt. For running jobs the client checks the running ID and uses a targeted interrupt. Use a recent ComfyUI with prompt-specific interruption. Older servers may ignore the ID. Avoid sharing those servers with other workloads.
- After restart, pending tasks are paused and previously active tasks are marked interrupted. Closing Workbench can leave remote work running on your local ComfyUI server. **Fetch output** retrieves completed files by the recorded prompt ID without submitting again, provided the same server still retains its history. **Edit & retry** restores the draft for a new submission.
- Workbench saves local PNGs under the profile’s assets directory. ComfyUI retains its own uploads and outputs. Back up the entire profile, including assets and SQLite. PNGs can contain prompt metadata. API JSON is stored locally, so keep secrets out of workflows.
- Import limit is 4 MiB. Upload limit is 64 MiB. Each job accepts up to 64 saved outputs of at most 128 MiB each, subject to decoder limits.

## Audio

Open **Audio**. Drop a recording or enter its full path. Choose a loopback port and the route your server supports. The default uses /v1/audio/transcriptions with a model ID. Check whisper.cpp to use /inference. Optional language codes include en and pl. Choose **Transcribe**. The server receives audio bytes with a generic filename. Supported input containers depend on the server. Upload limit is 128 MiB.

Type or edit spoken text. Use **Synthesize WAV** with a Windows desktop voice or select a local /v1/audio/speech service supporting WAV. Windows synthesis uses the system PowerShell and System.Speech with text supplied as data. Leave the voice field blank for the default. Use **Save transcript** for UTF-8 output. Playback is explicit and requires a trusted FFplay installation on PATH. Workbench does not capture microphone input.

## Video

Open **Video** and set the ComfyUI port. Image mode accepts an existing ComfyUI input filename or a local image upload. Text mode first renders a keyframe using the specified image checkpoint. Both modes use a Stable Video Diffusion checkpoint to generate the frame sequence. Set an appropriate frame count and FPS for that model. The built-in graph uses 1024 × 576 frames and SaveVideo.

For other architectures, select **API workflow**, import the graph and review its nodes and paths before submission. A custom graph runs on the trusted server and can have side effects. Try [the silent diagnostic workflow](assets/video-diagnostic-api.json) to check MP4 encoding without loading weights. It produces one second of solid-color frames. The toolbar shows progress when supplied by the server. Stop requests scoped cancellation. Fetch previous output recovers an unfinished submission if the server still has its history.

Saved video formats include MP4, MOV, WebM, MKV and GIF. The client accepts up to eight files per job and 2 GiB per file. Use **Play / preview** to open FFplay and **Export copy** to copy a selected file to a new absolute destination with the same extension. The profile keeps generated media, transcripts and notes under outputs and remembers the latest 100 output paths. Older files remain on disk.

## Workflows and extensions

1. Open **Workflows**, enter some duplicate lines in Working text and choose **Load cleanup example**. Approve the first action and inspect the deduplicated result. Saving a new Markdown note requires a separate approval.
2. With a local chat model selected, enter a goal and choose **Send goal to local planner**. Only the goal is sent for planning. Inspect each proposed action and the current working text before approval. A draft action sends the goal, instruction and working text to the active chat model. A search action uses the selected Knowledge collection and embedding endpoint. Each result replaces the working text.
3. In **Extensions**, enter the full path of [Clean notes](extensions/clean-notes.json) or [Research brief](extensions/research-brief.json), review the manifest and install it disabled. Enable it and choose **Prepare workflow**. For the research example, set the goal and put the search question in Working text. Preparing a workflow cannot run it. A prepared copy is independent of its registry entry. Clear plan discards the prepared copy.

Schema 1 manifests have name, description, schema and steps. The cap is eight actions and 64 KiB of JSON. Supported tools are deduplicate, count, find with term, search with query, draft with instruction and save_note. A query equal to {{input}} uses the current working text. Steps cannot provide paths or shell commands, and save_note always creates a new file under outputs/notes. This is a declarative extension interface. Executable plugins and unattended agents are unsupported.

## Privacy and troubleshooting

Inference is confined to 127.0.0.1 with proxies and redirects disabled. The optional repository client only fetches public metadata and weights from Hugging Face hosts. It does not receive chats. Third-party servers have independent network access. Use separate network restrictions if required.

The default Windows database is `%LOCALAPPDATA%\LocalAI\Workbench\data\workbench.sqlite`. It stores unencrypted chats, profiles, indexed paths, settings and cached metadata. Avoid secrets. Close the app before backing up. Snapshots are written every two seconds and at generation boundaries.

- Disconnected — verify the selected port and server log. For a compatible server run `curl.exe --noproxy "*" http://127.0.0.1:1234/v1/models` with its actual port. Check connection again after changing the configuration.
- No chat models — inspect the model manager. Install a supported text model in your runtime or configure a GGUF for llama.cpp.
- Generation error — reset parameters, check server output and retry. The stream times out after 180 seconds without data.
- Missing panels — Window → Reset layout. GPU metrics require NVIDIA NVML. Windows uses Wgpu with DirectX 12 or Vulkan. Linux builds target X11 and Wayland with Vulkan and remain unverified.

## Development

Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` and `cargo build --workspace`. Offline tests use temporary databases and loopback fixtures. With LM Studio installed and its server stopped, `cargo test -p workbench-app live_lms -- --ignored --nocapture` explicitly starts, queries and stops the server on port 1234.

For the opt-in ComfyUI tests, start an isolated CPU server on 127.0.0.1 port 18188 with custom and API nodes disabled. Run `cargo test --workspace live_comfy -- --ignored --nocapture`. The tests create diagnostic images, upload one, upscale it, verify history recovery and reopen a temporary workspace under target.

For live retrieval tests, run LM Studio on port 1234 with the Nomic embedding model available and run `cargo test --workspace live_knowledge -- --ignored --nocapture`. The app test uses live embeddings and a loopback chat fixture to check prompt construction, streaming and saved evidence. Only the supplied test PDF is indexed.

Build a local release with Python 3.11+ and the Windows x64 MSVC Rust toolchain. Cache the locked dependencies, then run python packaging/build.py. The packaging script runs Cargo offline, collects third-party notices and writes the ZIP and SHA-256 file to dist. It does not publish the build.

Opt-in tests include cargo test --workspace live_voice -- --ignored --nocapture for Windows speech and cargo test --workspace live_video -- --ignored --nocapture for MP4 output using the isolated server above. Neither test plays audio.

See [architecture](ARCHITECTURE.md), [verification](TASKS.md) and [roadmap](ROADMAP.md).

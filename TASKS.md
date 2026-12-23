# Phase 1 verification

- [x] Native Windows egui, egui_dock and Wgpu application built and launched twice with responsive windows and exit code 0.
- [x] Ollama model discovery, streaming, errors, incomplete responses and active request cancellation tested with loopback HTTP fixtures.
- [x] Application test sends a prompt, switches tabs, receives two chunks, flushes SQLite and reopens both tabs and the saved response.
- [x] Versioned SQLite migration, update and reopen test.
- [x] Hardware sampler, optional NVIDIA device 0, application log, inspector and conversation search implemented.
- [x] Formatting, Clippy with warnings denied, four tests and workspace build passed. Cargo occasionally copied incremental cache files when hard links were unavailable.
- [ ] Verify actual model output and cancellation against a live Ollama installation. No executable found on PATH or in the default install directory and port 11434 refused connections.
- [ ] Verify Linux, hardware readings against external monitors and interactive drag/drop.

## Phase 2
- [x] Provider abstraction, backend capabilities, model discovery, Ollama NDJSON and three OpenAI-compatible SSE profiles. Five workspace tests passed with loopback fixtures, including failure and cancellation paths. Workspace built under new binary name local-ai-workbench.exe.
- [x] Runtime manager and parameter inspector. Eight offline tests passed and workspace built. Explicit live LM Studio test started the loopback server, listed one model and stopped it. CLI confirmed stopped. Only an embedding model is installed.
- [x] Model manager. Ten offline tests passed and workspace built, including LM Studio native metadata, model operations and file indexing.
- [x] Opt-in public repository queue and integrity checks implemented. Twelve offline tests passed and workspace built, including repository input validation and fixture parsing. No external weights downloaded.
- [x] Same-runtime comparison sends an identical history to two chat models sequentially. The application test checks both saved responses, split tabs, and a separate empty chat after reopening.
- [x] A loopback file transfer test rejects checksum mismatch, publishes verified bytes and rejects filename collisions. Replaced the initial hard-link implementation after Windows denied link creation.
- [x] Formatting check, Clippy with warnings denied, 14 offline tests and offline workspace build passed. The separate opt-in LM Studio integration test also passed.
- [x] Two responsive Windows launches with exit code 0 in a separate test profile. The second launch reconnected to LM Studio, persisted an 84,106,624-byte embedding model and excluded it from chat. Verified the server was stopped afterward.
- [ ] Live chat, cancellation and comparison with installed generative models. Ollama and llama-server were unavailable on PATH and LM Studio had only an embedding model.
- [ ] Verify a real public repository transfer and model lifecycle operations on user-selected weights. No external model was fetched or deleted.
- [ ] SafeTensors serving requires a compatible external runtime. Authenticated endpoints, tool calling, rich chat rendering and cross-runtime concurrent comparisons remain outside this build.
- [x] Phase 5 implementation tracked below.

## Phase 3
- [x] Milestone 1. ComfyUI graph builders, API workflow validation and memory admission policy compiled. All 17 offline tests passed, including three generation tests for graph wiring, invalid imports and low or unknown resources.
- [x] Milestone 2. HTTP and WebSocket adapter compiled. All 19 offline tests passed including scoped queue cancellation and asset path validation. Live isolated ComfyUI CPU test submitted EmptyImage → SaveImage, retrieved two 128×96 PNGs, uploaded one, then verified ImageScaleBy output at 256×192. The initial isolated server reported a separate database initialization warning.
- [x] Milestone 3. Native Images workspace, session switching, queue controls, history, async previews and chat exclusion compiled. All 20 offline tests passed, including FIFO, priority, cancellation and restart recovery.
- [x] Milestone 4. Both isolated ComfyUI 0.22.0 tests passed with an in-memory server database. The live application test verified priority, real image files and restored SQLite history. A Windows launch on the restored image profile responded and closed with exit code 0.
- [x] Milestone 5. Fetch output recovers completed images without resubmitting. Live recovery returned byte-identical PNG data. Added verification of WebSocket progress isolation, binary preview framing and cancellation acknowledgement.
- [x] Final verification. Formatting check, Clippy with warnings denied, offline workspace build, 21 offline tests and two explicit ComfyUI integration tests passed. The final Windows executable opened the restored test profile, responded and exited with code 0. The isolated server used CPU mode, disabled custom and API nodes, and was stopped after testing.
- [ ] Checkpoint-backed diffusion, LoRA, VAE, ControlNet, model-based image editing and sampler previews require compatible local weights. No checkpoint was available in the default installation. No weights downloaded.
- [ ] Validate scheduling on a loaded GPU and interruption during real sampling. Resource threshold and cancellation behavior have offline coverage.

## Phase 4
- [x] Milestone 1. Native PDF extraction, UTF-8 ingestion, overlapping Unicode passages and SQLite collections compiled. All 24 offline tests passed. The two-page ReportLab fixture was independently checked with pypdf. Reopening, failed replacement rollback and collection deletion were tested.
- [x] Milestone 2. Loopback embedding adapters, resumable indexing and collection-scoped cosine retrieval compiled. 26 offline tests passed. A live LM Studio Nomic test ranked page 2 first for railway departure (0.745) and page 1 first for watering trees (0.779). The model was unloaded and the server stopped.
- [x] Milestone 3. Cited chat retrieval and per-answer evidence snapshots compiled. All 28 offline tests passed, including missing evidence, unsupported source references, and separating document text from system instructions.
- [x] Milestone 4. Native Knowledge workspace, collection management, excerpt browser, search, index controls, chat selector and task coordination compiled. All 28 offline tests passed before end-to-end testing.
- [x] Milestone 5. End-to-end tests ran both Ollama and OpenAI-compatible embedding fixtures, including out-of-order indexed results. The cited chat test verified the retrieved excerpt, absence of the unrelated page and local filename in the request, streamed response and persisted source mapping. Interrupted indexing kept the first batch and resumed the remainder.
- [x] Final verification. Formatting, Clippy with warnings denied, offline workspace build and all 30 offline tests passed. Two opt-in live Nomic tests passed, including the app worker with a loopback chat fixture. LM Studio was restored to its stopped and unloaded state. The Windows 0.4 executable reopened a separate test profile, responded and exited with code 0.
- [ ] Verify answer quality and citation support with an actual generative model. Only an embedding model was installed. Scanned PDF OCR, authenticated providers and large-corpus benchmarking remain outside this build.

## Phase 5
- [x] Milestone 1. Audio adapters and no-overwrite export compiled. All 32 offline tests passed. A live Windows speech test generated a 158,766-byte WAV without playback. Whisper and compatible speech endpoints were tested using local fixtures.
- [x] Milestone 2. Video graph builders, streaming output and recovery compiled. 33 offline tests passed. ComfyUI 0.22.0 produced and recovered a byte-identical diagnostic MP4. FFprobe verified 12 frames at 320 by 180 with no audio stream. FFmpeg decoded the clip.
- [x] Milestone 3. Typed agent actions and declarative extension registry compiled. All 36 offline tests passed. Tests reject shell and path capabilities, require enablement, preserve registry state and verify that processing text does not create a note until a separate save action.
- [x] Milestone 4. Native Audio, Video, Workflows and Extensions views compiled. All 39 offline tests passed, including rendering each view, cancelling the worker and reopening a plan at the next unapproved step.
- [x] Milestone 5. Release packaging produced an offline Windows x64 ZIP, external SHA-256, dependency notices, portable executable, examples and a per-user installer. Verified extraction, isolated installation without shortcuts, responsive launch and clean exit. Uninstallation preserved the test profile byte for byte.
- [x] Final verification. All 40 offline tests passed. A loopback planner test accepted a valid streamed JSON plan and rejected a shell proposal. Formatting, Clippy with warnings denied, debug build and optimized Windows build passed.
- [ ] Live verification requires a Whisper-compatible server, an HTTP speech server, suitable generation checkpoints and a chat model. No model weights or other inference runtimes were installed. Audible playback and Start menu shortcut creation were not tested.
- [ ] The Windows package is unsigned. External publication and non-Windows packaging were not performed.

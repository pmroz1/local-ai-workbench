# Local AI Workbench

## Ownership

- app owns the eframe event loop, dock tree, conversation selection, single active job, logs and SQLite writer lifetime.
- core defines Chat, Message and provider events. Chat::start builds a request from system instructions and prior nonempty messages before opening an assistant reply.
- providers implements InferenceProvider through a shared local HTTP adapter with Ollama NDJSON and OpenAI SSE decoding. Backend profiles supply capability filters in both the inspector and request serializer. LM Studio prefers native model metadata and falls back to the compatible listing.
- runtime discovers executables and manages one explicit controller. A worker owns the child or LM Studio CLI session. Bounded log forwarding keeps child output draining. LM Studio exposes service control instead of a child server handle. Status and port checks reduce the risk of stopping a different service but cannot identify a replacement on the same port.
- models isolates HTTPS repository operations from inference. Downloads require session opt-in, a public repository and an explicit destination. Only checksum-bearing weight files are offered. The queue pins a revision, verifies size and SHA-256, and publishes without overwriting existing files.
- storage owns the SQLite connection, schema version and atomic snapshot replacement.
- hardware samples CPU, RAM and optional NVIDIA device 0 on a separate thread. Missing measurements remain unavailable.

## Execution

Tokio runs HTTP requests independently of rendering. A generation owns one conversation index until a terminal event arrives. Stable indices depend on append-only history. Closing a tab only removes its view. A one-shot cancellation signal drops the stream. The UI drains up to 512 events per frame and repaints regularly during requests.

## Durability

The UI serializes a versioned database's workspace payload as JSON every two seconds, at generation boundaries and on shutdown. Dock state uses embedded RON to preserve nonfinite geometry. A writer thread skips identical snapshots and commits changes. Shutdown joins the writer. Recovery marks unfinished replies interrupted and resets unreadable layout data independently of chat history.

Whole-workspace serialization and linear search suit the initial single-user workload. Large histories will require indexed message rows and incremental persistence. Phase 2 holds an exclusive profile lock. Phase 1 predates this lock and should be closed before opening the same profile.

## Extensions

One active runtime serves all tabs. Comparison snapshots the draft, parameters and history before the first request. Successful completion opens a split and sends that snapshot to the second model. Cancellation clears the pending comparison. Runtime connections are restored on launch. Executables are never launched automatically. Concurrent scheduling will require job identifiers on events. The generation crate stores image assets separately and the workspace records their filenames. No workflow, executable or model-suggested tool is run by this build.


## Phase 3 media path

The generation crate builds API node maps and holds the loopback ComfyUI client, admission rules and image decoder. The app owns editable sessions and immutable job inputs. Each job records its target port, prompt ID, state, creation time, priority and output filenames. Model discovery and upload run asynchronously. Importing JSON requires a separate trust acknowledgement before queueing.

The dispatcher admits waiting jobs in priority order, then FIFO. It checks the current hardware sample and chat activity. The in-flight cap bounds submissions even when the server queues internally. A per-job watch channel carries the most recent progress and preview. A separate result channel delivers completion and failure. Blocking workers handle file reads, decoding, resizing and atomic asset publication. Texture allocation stays on the UI thread.

The client opens a dedicated loopback WebSocket per submission and polls prompt-specific HTTP history for final status. Image downloads use encoded query parameters. Server-supplied names are never used as local filenames. Asset files are assigned UUIDs and persisted without overwriting existing files. The app records the result in its SQLite snapshot. File publication and the subsequent snapshot are separate operations, so an abrupt exit may leave an unreferenced asset. On restart, incomplete jobs are never automatically resubmitted.


## Phase 4 knowledge path

workbench-knowledge owns a separate schema-versioned knowledge.sqlite in the selected profile. Collection IDs are never reused. Each document belongs to one collection. Foreign keys cascade deletions to its passages. File extraction precedes the replacement transaction so failed imports retain the previous version. The native lopdf parser extracts one physical page at a time. Passages contain up to 1,100 Unicode characters with roughly 120 characters of overlap. PDF passages never cross pages.

The embedding provider reuses the inference adapter’s loopback client. Nomic Embed inputs use document and query prefixes. Indexing requests up to eight passages per batch, validates dimensions and finite nonzero norms, and commits normalized little-endian float32 vectors in one transaction per batch. Pending passages are resumable after cancellation. A provider, port and model ID identify the embedding space. Search streams rows through an exact cosine scan and keeps the best 1–12 matches above the threshold. This is linear in indexed vectors and suited to personal collections.

The Knowledge worker handles extraction, indexing, browsing and search off the UI thread. The scheduler gates competing image, model and chat tasks. For chat, retrieval runs inside the existing cancellable generation job. The adapter augments a transient copy of the outbound question with JSON excerpts and separate system instructions. Empty results and retrieval errors fail closed. Local file paths are not included in the context. A typed evidence event precedes the streamed answer and saves a snapshot keyed by assistant message position. Source IDs refer to the current answer. Citation checks are syntactic and do not establish factual correctness.


## Phase 5 advanced capabilities

The advanced crate implements local speech protocols, playback, export and supervised workflow execution. The app persists settings, editable text, recent outputs, plans, progress between steps and the declarative extension registry. Running processes and approvals never resume automatically. The foreground worker shares admission checks with chat, image dispatch, model management and indexing. One action runs at a time. Stop signals a cancellable future or a scoped ComfyUI interrupt. Local child processes use kill-on-drop. File copies already started on blocking workers may finish.

Windows desktop speech uses a fixed System.Speech script. User text travels through standard input. The voice and rate are supplied separately. Local HTTP speech uses loopback with redirects and proxies disabled. Playback invokes FFplay directly with restricted demuxers and file protocol. The generation crate reuses ComfyUI submission and progress tracking for video. Each accepted video is streamed to a temporary file, checked for an expected container signature and published under a random filename without replacing existing files.

The planner and extension loader share strict versioned manifest validation. Unknown fields and actions are rejected. Registry entries are copied on installation and initially disabled. The executor receives a single approved action and an immutable snapshot of the goal, working text, active model and collection. It has no shell or arbitrary filesystem tool. The note action has only the profile notes directory. Cancellation or failure leaves the step pending.

The Windows release uses the GUI subsystem and displays startup failures in a native message box. Packaging explicitly enumerates distributable files and excludes user profiles, service credentials, installed models and test outputs. The optional installer checks payload hashes and only removes matching versioned files.

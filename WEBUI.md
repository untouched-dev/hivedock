# HiveDock Native WebUI & SkillCorpus

HiveDock runs as a **pure server-hosted WebUI** (no Tauri, WebView, or desktop tray required). The Rust binary serves both the REST/SSE RPC backend and the built React/Vite frontend directly over HTTP.

## Quick Start

### Production build
```bash
npm run build
npm start
```

### Configuration (CLI flags or environment variables)

| Flag | Env var | Default | Description |
|---|---|---|---|
| `--host=<addr>` | `HIVEDOCK_HOST` | `127.0.0.1` (`0.0.0.0` in `npm start`) | Bind address for the WebUI server |
| `--port=<port>` | `HIVEDOCK_PORT` | `8080` | WebUI HTTP port |
| `--dist=<dir>` | `HIVEDOCK_DIST` | `frontend/dist` | Path to built frontend static assets |
| — | `HIVEDOCK_AGENT_PORT` | `9420` | Local agent hook, memory context & SkillCorpus API port |

### Development
```bash
# Terminal 1: Rust backend WebUI server on :8080 + Agent API on :9420
npm run dev

# Terminal 2: Vite dev server on :1420 (proxies /api -> :8080)
npm run dev:ui
```

## Native Browser Architecture

- **`POST /api/invoke/:cmd`** — Typed RPC dispatch across all HiveDock & SkillCorpus commands (accepts both `snake_case` and `camelCase` arguments).
- **`GET /api/events`** — Server-Sent Events (SSE) stream for live backend updates and `Channel<T>` streaming progress.
- **`POST /api/fs/list`, `/api/fs/mkdir`, `GET /api/fs/download`, `POST /api/fs/upload`** — Powers the built-in server-side file/folder picker modal (`ServerFilePickerModal.tsx`) replacing native desktop dialogs.
- **`GET /api/health`** — Server status, mode (`web`), version, and `skillcorpus: true`.

## SkillCorpus Pipeline

Inspired by [EverMind-AI/SkillCorpus](https://github.com/EverMind-AI/SkillCorpus), HiveDock includes a self-contained Rust curation and retrieval pipeline stored in `<config_root>/skillcorpus.db`:

1. **Aggregate** — GitHub repositories (`anthropics/skills`, `openai/plugins`, custom `owner/repo`), local directories, EverMind SkillHub API search, or raw `SKILL.md` ingestion.
2. **Parse** — Passive YAML frontmatter extraction (`yaml-rust2`) and token estimation.
3. **License Gate** — SPDX normalization into `GREEN` / `YELLOW` / `RED` / `UNKNOWN` tiers.
4. **Safety Gate** — Configurable `blocked.*` regex hard-blocks (seeded with `blocked.malware`) plus high-precision hard-gate signals (`prompt_injection`, `cmd_injection`, `unsafe_exec`, `auth_bypass`). Safety exclusions are soft-deleted with `superseded_by = NULL`.
5. **16-Class Taxonomy** — Classifies skills across `DEV`, `FRONTEND-UI`, `DEVOPS-INFRA`, `TESTING`, `SECURITY`, `DATA`, `AI-ML`, `AUTH`, `DOC-PROC`, `WRITING`, `MULTIMEDIA`, `COMMS`, `WORKFLOW`, `PRODUCTIVITY`, `META`, and `OTHER`.
6. **3-Facet Quality Scoring** — Evaluates `utility` (0.50), `robustness` (0.35), and `safety` (0.15) separately, applying safety degradation (3–7) and hard-gating (< 3).
7. **Deduplication** — SHA-256 exact content hash dedup + normalized-name Jaccard near-dup merging (`superseded_by` lineage).
8. **Task-Specific Matching** — BM25-style retrieval weighted by quality score and category boost, producing a token-budgeted Markdown context pack ready to inject before an agent answers.

### SkillCorpus HTTP Endpoints

Available on both the WebUI server (`:8080/api/skillcorpus/*`) and the Agent HTTP server (`:9420/skillcorpus/*`):

- `GET /skillcorpus/stats` — Corpus counts, license tiers, 16-class distribution, sources, blocked patterns.
- `GET /skillcorpus/search?q=...&category=...&limit=...` — Search active vetted skills.
- `POST /skillcorpus/match` — Body: `{ "task": "...", "top_k": 5, "green_only": true, "max_context_tokens": 4000 }`. Returns ranked matches and `context_markdown`.
- `GET /skillcorpus/skills/:id` — Read full `SKILL.md` record.
- `GET /api/skillcorpus/export?green_only=true` — Download active corpus as JSONL.

## Integrated Native Modules

All modules are implemented natively in Rust and React using HiveDock's exact design tokens (`fluent.css` — Fluent Light/Dark & Hive Beeswax/Obsidian themes):

- **Knowledge Vault (`knowledge_vault.rs` + `KnowledgeVault.tsx`)** — Partitioned Markdown docs (`user` / `project` / `shared`), project notebooks, daily logs, `[[wikilink]]` vault health audit, and deterministic `read_if` agent preamble (`GET :9420/knowledge/preamble`).
- **Code Graph & Citations (`code_graph.rs` + `CodeGraph.tsx`)** — Local multi-language symbol & import graph (Rust, TS/TSX, JS/JSX, Python, Go), source-cited memory anchors (`file:symbol:line`), human-in-the-loop review (`draft` → `approved` / `rejected`), and automatic stale memory detection when anchored code hashes change.
- **Fleet & Spec Engine (`fleet_specs.rs` + `FleetSpecs.tsx`)** — Explicit task specs with scope, acceptance criteria, dependency blocker gating, independent verification command runner, git branch/drift snapshots, and crash-resumable SQLite run logs.

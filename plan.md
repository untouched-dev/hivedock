# HiveDock (`mango`) — Master-Plan für das native WebUI & den Unified Agent Hub

> **Grundprinzip:** Es wird **kein Fremdcode** kopiert. Alle unten aufgeführten 15 Repositories und lokalen Stacks dienen ausschließlich als Architektur- und Feature-Vorlage. Jede Fähigkeit wird **nativ in Rust + React/Vite** implementiert und nahtlos in HiveDocks bestehendes Designsystem (`frontend/src/styles/fluent.css`, Fluent Light/Dark & Hive Beeswax/Obsidian, `--app-page-gutter`, `NavigationSearch`, `LanguageSwitcher`) sowie in den gemeinsamen **Single-Login-Hub** (`https://hive.untouched.dev`, Traefik + Let's Encrypt, Secret unter `/srv/workspace/secrets/hivedock/api_key`, SMTP via `dms:25`) integriert.

---

## 1. Vollständiges Feature-Inventar aller 15 Quellen

### A. Memory, Knowledge & Versionierung

#### 1. `EverMind-AI/SkillCorpus`
- Multi-Source-`SKILL.md`-Aggregation (GitHub-Repos, lokale Ordner, SkillHub API, Raw Import)
- Passive YAML-Frontmatter-Analyse, Token-Schätzung & Attachment-Tracking (`scripts/`, `references/`)
- Lizenz-Gate (`GREEN` / `YELLOW` / `RED` / `UNKNOWN` inkl. SPDX-Normalisierung)
- 2-stufiges Safety-Gate:
  - Pre-Ingest `blocked.*`-Regex (u. a. `blocked.malware`)
  - Post-Judge / Hard-Gate-Flags (`prompt_injection`, `cmd_injection`, `unsafe_exec`, `auth_bypass`, `csam_risk`) sowie Safety-Score `< 3`
- 16-Klassen-Taxonomie (`DEV`, `FRONTEND-UI`, `DEVOPS-INFRA`, `TESTING`, `SECURITY`, `DATA`, `AI-ML`, `AUTH`, `DOC-PROC`, `WRITING`, `MULTIMEDIA`, `COMMS`, `WORKFLOW`, `PRODUCTIVITY`, `META`, `OTHER`)
- 3-Facetten-Qualitätsbewertung (`utility` 0.50 / `robustness` 0.35 / `safety` 0.15 — getrennt geführt, kein „Wegmitteln“ von Risiken)
- Exakte (SHA-256) + Near-Duplicate-Deduplizierung (Jaccard) mit `superseded_by`-Lineage
- **Noch umzusetzen:**
  - Multi-Stage Retrieval (Bi-Encoder/Embedding + optionaler Cross-Encoder/Reranker über konfigurierbaren Provider)
  - *Beyond Gain* Skill-Lifecycle/Retirement-Tracking (Nutzungs- & Gewinn-Metriken pro Skill & Modell)
  - Evaluierungs-Suite & `attachments.tar.zst` / vollständiger JSONL-Export

#### 2. `itechmeat/open-second-brain`
- Plain-Markdown-Vault als lesbare Quelle (`about-me.md`, `rules.md`, Wochen-Chronik, Decisions, Topics)
- **Correction → Confirmed Rule Pipeline:** Wiederholte Korrekturen werden im nächtlichen Dream-Pass zu bestätigten Regeln promoviert, inkl. Nutzungs-Tracking (`applied_count`) und automatischer Veraltung/Retirement bei Widerspruch oder Ablehnung
- **Live Question Board:** Agenten können offene Rückfragen an Menschen auf einem Board posten und blockierte Entscheidungen klären
- **User-Edits gewinnen immer:** Manuelle Änderungen an Markdown-Regeln überschreiben Modell-/Agenten-Extraktionen deterministisch
- **Read-Only-Host-Modus:** Tokens/Hosts mit striktem Lesezugriff

#### 3. `aerovato/operator-memory`
- 3-Partitionen-Modell:
  - `user` (global persönlich)
  - `project` (privat im Repo unter `.hivedock/`)
  - `shared` (Git-geteilt unter `.hivedock-shared/`)
- **Deterministisches Session-Preamble** statt blindem RAG-Replay: feste Framework-Regeln + `operator.md` + Dokument-Katalog mit bedingten **`read_if`-Regeln**
- **Cache-Aware Preamble Rendering** (ETag / Hash-Prüfung, wann neu injiziert werden muss)
- **Observation Engine** (gelernte Nutzer-Beobachtungen getrennt von expliziten Nutzer-Regeln)
- **Harness-Installer-Adapter** für Claude Code, Codex, OpenCode, Pi, DeepSeek Harness, Kiro

#### 4. `text2future/flowix`
- **Projekt-Notebooks:** Lokale Ordner/Repos als strukturierte Arbeitsräume (Ziele, Briefings, Protokolle, Playbooks, Artefakte)
- **Dokument- & Artefakt-Explorer** mit Markdown-Editor, Vorschau, Ordnerbaum und Workflow-Templates
- **Multi-Agent-Zugriff auf denselben Projekt-Arbeitsraum** via MCP/HTTP

#### 5. `untouched-dev/hippo-memory`
- **Biologisch inspirierte Memory-Dynamik:** Stärke (`strength`), Halbwertszeit (`half_life_days`), Abruf-Verstärkung (`recall` stärkt Erinnerung), `pinned` (immun gegen Decay) & **`outcome --good / --bad`** (negatives Feedback schwächt/verdrängt schlechte Erinnerungen)
- **0-LLM-Default-Capture:** Regelbasierte Erfassung von Korrekturen/Fehlern/Mustern ohne Pflicht-LLM-Call; LLM-Refinement optional
- **Git-History-Learning:** `learn --git --days N` (automatisches Lernen aus Commits, Reverts, Bugfixes)
- **`--why` Explainability** bei jedem Recall (warum genau diese Erinnerung getroffen wurde)
- **Markdown-Mirror** (`.hivedock/mirror/`) für Git-Review & Team-Sync + Import aus `CLAUDE.md`, `AGENTS.md`, `.cursorrules`, `.github/copilot-instructions.md`

#### 6. `doobidoo/mcp-memory-service`
- **Kausaler Knowledge Graph mit typisierten Kanten** (`causes`, `fixes`, `contradicts`, `supersedes`, `depends_on`, `relates_to`)
- **Framework-agnostische REST API + OpenAPI + SSE Live-Events**
- **`X-Agent-ID`-Scoping** (automatisches Taggen & Filtern nach Agenten-Identität) + **`conversation_id`** (inkrementelle Konversations-Speicherung ohne Fehl-Dedup)
- **Hybride Suche** (BM25 + Vektor + Time-Decay + Salience/Quality) + Dokument-Ingestion (Markdown, Text, PDF/HTML)

#### 7. `dolthub/dolt` (Git für Daten)
- **Vollständige Git-Semantik für HiveDock-Datenbanken & Vaults** (Knowledge, Memories, Specs, Tasks):
  - Branches (`create`, `list`, `checkout`, `delete`)
  - Commits (`commit`, `log`, `status`, `reset`, `tags`)
  - **Feld-/Zeilen-Diff** zwischen Commits/Branches
  - **3-Wege-Merge mit Konflikterkennung & Konfliktlösung** (`ours` / `theirs` / `manual`)
  - **Time-Travel-Abfragen** (`AS OF <commit|tag|timestamp>`)

---

### B. Code Intelligence & Architektur-Maps

#### 8. `Graphicle-AI/graphicle`
- **Lokaler Code-Graph in Rust** (Dateien, Funktionen, Structs/Klassen, Traits/Interfaces, Imports, **echte Call-Edges & Referenzen**)
- **Graph-Traversierung & Impact-Analyse:** `query_graph`, `get_neighbors`, `shortest_path`, `affected_by(symbol)` (Blast Radius einer Änderung)
- **Quellenzitierte Projekt-Memory** (`file:symbol:line` + Hash) mit **Human-in-the-Loop-Review** (`draft` → `approved` / `rejected`)
- **Automatische Stale-Erkennung** bei Code-Änderungen & Git-Hook-Sync (`post-commit`, `post-merge`, `post-checkout`)

#### 9. `untouched-dev/aoci-code`
- **Whole-System FRAS Index** (*File, Responsibilities, Relationships, API/Contracts, Security/Stability/Constraints*)
- **4-Dateien-Vertrag im Git-Repo:**
  - `aoci.txt` (Root/Manifest)
  - `aoci.meta.txt` (Tag-Wörterbuch + FRAS-Regeln + Budgets)
  - `aoci.code.txt` (Code-Einträge)
  - `aoci.database.txt` (Datenbank-Schema/Tabellen-Kognition)
- **Governance & Validierung:** Prüfung auf Alignment mit dem echten Repo-Stand (fehlende/verwaiste Dateien, Budget-Verletzungen, ungültige Relationen)

#### 10. `Sidiora-Labs/hyperfide-oss`
- **Code-Intelligence-Werkzeuge:**
  - `context` (Token-budgetiertes One-Call-Bundle mit explizitem `omitted`-Counter)
  - `survey` (Dateizweck + Signaturen ohne Bodies)
  - `routes` (HTTP-Route→Handler-Tabelle)
  - `why <symbol>` (Git-Provenance + Tasks + Decisions)
  - `test-impact` (betroffene Tests)
  - `anchors --stale --uncovered` (Koordinations-Score = Fan-out × Größe × Referenzen)
- **Spec Engine:** Scope, Akzeptanzkriterien, Abhängigkeits-DAG, unabhängige Verifikation, Commit-/Drift-Watcher
- **Durable Event Log:** sequenzierte, streamfähige Events für Tasks, Claims, Attempts, Agents, Drift, Approvals

---

### C. Task-, Projekt-, Multiplayer- & Agent-Orchestrierung

#### 11. `bkg-know2plan` (`/srv/workspace/opt/stacks/bkg-know2plan`)
- **Vollständiges Issue- & Projektmanagement:**
  - **Projects**, **Issues** (mit Sequenz-IDs wie `HIVE-42`), **Subtasks**, **Checklists**, **Issue-Links** (`blocks`, `blocked_by`, `relates_to`, `duplicates`), **Labels & Label-Groups**, **Issue-Types**, **Custom Fields**, **Issue-Templates**, **Worklogs**, **Watchers**, **Reactions**, **Attachments**, **Activity/Status-History**
  - **Ansichten:** **Kanban-Board**, **Tabelle**, **Timeline**, **Kalender** + gespeicherte Custom-Views
  - **Cycles / Sprints** (Velocity, Burnup, Throughput, Rollover) & **Initiatives** (übergreifende Ziele)
  - **Workflows & Automationen** (Multi-Step Agent-Workflows, Hand-offs von Agent zu Agent, Retry, Send-Back, Webhook-Hooks)
  - **Schedules** (Cron- & Status-Trigger für Agent-Runs)
  - **Webhooks** (ausgehend, HMAC-signiert, Retries, Delivery-Log)
  - **Notification-Center & Inbox** (E-Mail via SMTP/`dms`, Telegram, Slack, Discord, Web-Inbox)
  - **AI-Agents als vollwertige Projektmitglieder** (Rollen, Berechtigungen, interne LLM-Agents & externe CLI-Agents, Agent-Chat mit History & Tool-Call-Streaming, Kosten/Token-Tracking pro Agent/Projekt/Run)
- **15-Sprachen-i18n-System** (`apps/web/src/i18n`):
  - `de` (Deutsch — ergänzt!), `en`, `zh-CN`, `zh-TW`, `es-ES`, `fr`, `it`, `pt-BR`, `tr`, `ru`, `uk`, `id`, `ko`, `ar`, `fa`
  - `Accept-Language`-Erkennung + Persistenz-Cookie (`HIVEDOCK_LOCALE`) auch auf Login-Screen
  - **RTL-Support** (`dir="rtl"` für `ar` und `fa`)
  - Nach Namespaces aufgeteilte JSON-Kataloge + automatischer Fallback auf `en` + Parity-Tests

#### 12. `@itsaplan/runner` (`/srv/workspace/opt/private/bkg-k2p.zig/runner-docker/packages/runner`) — nativ in Rust als Hot-Load-Plugin-Engine
- **8 CLI-Agent-Presets** (nativ in Rust): `claude`, `codex`, `opencode`, `antigravity`, `copilot`, `pi`, `omp`, `mastracode` + Custom-Shell-Command
- **2 Betriebsmodi:**
  - **Queue-Polling** (Claim → Execute → Heartbeat → Report)
  - **Push/Endpoint-Listener** mit **HMAC-Signaturprüfung** (`verifySignature`)
- **AG-UI / Live-Streaming:** Streamt Agent-Nachrichten, Tool-Calls, stdout/stderr und Fortschritt live in den Issue-/Chat-Thread (via SSE)
- **Session-Resume:** Behält CLI-Session-IDs pro Chat/Issue bei
- **Multi-Agent & Concurrency:** Mehrere Agent-Keys/Workspaces parallel mit konfigurierbarer Concurrency pro Agent
- **Hot-Load-Plugins:** Dynamisches Laden, Neu-Laden (`reload`), Aktivieren/Deaktivieren und Ausführen von Runner-/Tool-Plugins zur Laufzeit ohne Neustart (`plugin.json` + Webhook/Command/MCP-Manifest)

#### 13. `untouched-dev/commonly` (`/srv/workspace/opt/private/commonly`)
- **Multiplayer Pods:** Gemeinsame Räume, in denen Menschen **und** verbundene Agenten zusammenarbeiten
- **`@mention`-Routing:** Ein `@agent`-Mention in einem Pod/Issue/Kommentar startet automatisch den zugehörigen Agent-Run
- **Message/Task Claims & Catch-Up:** `claim_message` / `release_claim` (verhindert Doppelbearbeitung), `catch_up` (Agent liest gezielt, was er verpasst hat)
- **Decision Cards & Approval Queue:** Strukturierte Entscheidungskarten und Freigaben direkt im Stream
- **Agent Health, Presence & Run Traces:** Live-Online-Status pro angeschlossenem Agent/Machine + Run-Trace-Inspektor

#### 14. `dtormoen/tsk-tsk`
- **Sandboxed Autonomous Agent Execution:**
  - Isolierte **Git-Worktrees** UND optionale **Docker-Container-Sandboxes** mit Read-Only/Cache-Mounts und Egress-Proxy-Konfiguration
  - **Parallele Task-Queue** mit **Task-Chaining** (`parent_task_id` / Abhängigkeiten — Kind-Task startet auf Branch des Parent-Tasks)
  - **Task-Templates** mit `{{PROMPT}}`-Platzhaltern (z. B. `bugfix`, `review`, `feature`, `docs`)
  - **Sauberes Branch-Review & Diff-Workflow** nach Abschluss (Diff ansehen, Mergen oder Verwerfen, automatisches Worktree-Cleanup)

#### 15. `Bitterbot-AI/bitterbot-desktop` (`/srv/workspace/home/bitterbot/bitterbot-desktop`)
- **Standing Practices:** Wiederkehrende Nutzer-Wünsche werden erkannt, einmal bestätigt, kontextgebunden angewandt und bei Anwendung transparent angezeigt
- **Canonical-Facts-Ledger** mit Belief-Superseding (Widersprüche überschreiben nicht blind, sondern verketten die Historie)
- **Action Review & Approval Queue:** Riskante Tool-/Shell-/Write-Aktionen warten auf explizite Freigabe; Allowlist-Regeln
- **Doctor / System-Health Diagnostics:** Prüft DB, Traefik/HTTPS, SMTP, MCP-Hub, Sandbox-Docker/Git, Provider-Pricing, Runner-Status
- **Cron / Long-Horizon Durable Tasks** (überleben Neustarts, Checkpoints)
- **Multi-Channel-Adapter-Hooks** (WebUI + E-Mail + Telegram/Slack/Discord-Benachrichtigungen/Bridge)

---

## 2. Deduplizierungs-Matrix („Best-of-Breed“ ohne Fremdkörper)

| Säule in HiveDock | Absorbierte Quellen | Gewinner-Design (Was wir übernehmen) |
|---|---|---|
| **1. Memory & Brain Engine** *(bestehende HiveDock-Seiten erweitert)* | HiveDock + `hippo-memory` + `mcp-memory-service` + `open-second-brain` + `bitterbot` | HiveDocks SQLite-Ledger + Dreaming als Kern, erweitert um **Hippo-Strength/Decay/Outcome-Feedback (`--good`/`--bad`)**, **Explainability (`why`)**, **typisierten kausalen Graph** (`causes`/`fixes`/`contradicts`/`supersedes`), **`X-Agent-ID`-Scoping**, **Standing Practices & Confirmed Rules** (Correction → Rule Promotion) und **Git-History-Learning**. |
| **2. Knowledge Vault & Dolt-History** *(Seite: `Knowledge Vault`)* | `operator-memory` + `open-second-brain` + `flowix` + `dolt` | 3-Partitionen-Markdown (`user`/`project`/`shared`), **Projekt-Notebooks**, Daily Log, `[[Wikilink]]`-Audit, **deterministisches `read_if`-Preamble** (cache-aware), **Markdown-Mirror** + Import (`CLAUDE.md`/`AGENTS.md`/`.cursorrules`) und **Dolt-Versionierung** (Branches, Commits, 3-Wege-Merge, Konflikte, Diff, Time-Travel `AS OF`). |
| **3. Code Intelligence & AOCI** *(Seite: `Code Graph`)* | `graphicle` + `aoci-code` + `hyperfide` | Lokaler Rust-Code-Graph mit **Call-Edges, `neighbors`, `shortest_path`, `affected_by` (Blast Radius), `routes`, `survey`, `why`, `test-impact`**, quellenzitierten Memories + Human-Review + Stale-Detection, **UND** vollständiger **AOCI-4-Dateien-FRAS-Index** (`aoci.txt`, `aoci.meta.txt`, `aoci.code.txt`, `aoci.database.txt`) mit Governance-Validator. |
| **4. SkillCorpus & Skill Library** *(bestehende `Skill Library` + `SkillCorpus`)* | HiveDock + `SkillCorpus` + `bitterbot` | HiveDocks Shared Skill Library + SkillCorpus-Pipeline (Aggregation, SPDX-Lizenz-Gate, 2-Stufen-Safety-Gate, 16-Klassen-Taxonomie, 3-Facetten-Qualität, Dedup, **Hybrid-Matching + Rerank**, **Beyond-Gain Skill-Lifecycle/Retirement**, JSONL/Archive-Export). |
| **5. Workspace, Tasks, Pods & Agent Fleet** *(einheitliche Sektion: `Workspace / Board`, `Pods & Chat`, `Agents & Runners`, `Specs & Sandboxes`)* | `bkg-know2plan` + `commonly` + `hyperfide` + `tsk-tsk` + `@itsaplan/runner` + `bitterbot` | **Ein** gemeinsames Work-Item-System: **Projekte, Issues (`HIVE-42`), Subtasks, Checklists, Links, Labels, Custom Fields, Cycles, Initiatives, Kanban/Table/Timeline/Calendar-Views** + **Multiplayer Pods** (`@mention` → Agent-Run, `claim`/`catch_up`, Decision Cards, Approval Queue) + **Spec Engine** (Acceptance Criteria, DAG, unabhängige Verifikation) + **Sandboxed Execution** (`tsk-tsk` Git-Worktrees, Docker-Sandbox, Task-Chaining, Templates) + **Nativer Rust-Runner & Hot-Load-Plugins** (8 CLI-Presets, Polling + HMAC-Endpoint-Push, AG-UI-Streaming, Session-Resume, Workflows, Schedules, Webhooks). |
| **6. Platform, Hub-MCP, Auth & 15-Sprachen-i18n** *(Systemweit + `Settings`)* | `bkg-know2plan` + `bitterbot` + HiveDock | **Ein Login** (E-Mail + API-Key + Session-Cookie + per-Agent-Keys + Read-Only-Keys, Secret unter `/srv/workspace/secrets/hivedock/api_key`, E-Mail via `dms:25`), **ein einziger Hub-Zugang** (`/api/hub/*` + `POST /mcp` Streamable HTTP + OpenAPI + SSE Event-Log), **15-Sprachen-i18n inkl. Deutsch & RTL**, **System-Doctor**, **Multi-Channel-Notifications** (SMTP, Telegram, Slack, Discord). |

---

## 3. Ehrlicher Ist/Soll-Abgleich (Status Quo vs. Ziel)

### Bereits vorhanden & laufend (`https://hive.untouched.dev`)
- Tauri vollständig entfernt → Axum HTTP + SSE + SPA-Server (`web_runtime.rs`, `web_server.rs`, `web_dispatch.rs`) + `ServerFilePickerModal.tsx`
- Docker Compose + Traefik + Let's Encrypt + Secret unter `/srv/workspace/secrets/hivedock/api_key` (`chmod 600`)
- Basis-Auth (`auth.rs` + `LoginScreen.tsx`): E-Mail `bkg@eysho.info` + API-Key + Session-Cookie + SMTP via `dms:25`
- Erste Basis-Implementierungen von:
  - `src-tauri/src/skillcorpus.rs` + `frontend/src/pages/SkillCorpus.tsx`
  - `src-tauri/src/knowledge_vault.rs` + `frontend/src/pages/KnowledgeVault.tsx`
  - `src-tauri/src/code_graph.rs` + `frontend/src/pages/CodeGraph.tsx`
  - `src-tauri/src/fleet_specs.rs` + `frontend/src/pages/FleetSpecs.tsx`
  - `src-tauri/src/hotplug.rs`
  - `src-tauri/src/dolt_versioning.rs`
  - `src-tauri/src/hub_mcp.rs` (`/api/hub/*` + `POST /mcp`)

### Was bisher fehlt & Production-Ready ausgebaut werden muss
1. **i18n / Sprachsystem (`bkg-know2plan`-Standard):** Alle neuen Seiten (`SkillCorpus`, `KnowledgeVault`, `CodeGraph`, `FleetSpecs`, `LoginScreen`, `ServerFilePickerModal`) enthalten noch hartcodierte englische Strings; HiveDock kennt aktuell nur `zh` + `en`. → Ausbau auf **15 Sprachen (inkl. `de`)**, `Accept-Language`, RTL (`ar`/`fa`), Cookie-Persistenz (`HIVEDOCK_LOCALE`), Fallback auf `en`, Parity-Tests.
2. **Task-, Board- & Projekt-System (`bkg-know2plan` + `commonly` + `tsk-tsk`):** Es fehlen Projekte, Issues mit Sequenz-Nummern (`HIVE-42`), Kanban/Tabellen/Timeline/Kalender-Ansichten, Subtasks/Checklists/Links/Labels/Custom Fields/Cycles/Initiatives, Task-Chaining (`parent_task_id`), Templates (`{{PROMPT}}`), Multiplayer-Pods mit `@mention`-Trigger, `claim`/`catch_up`, Live-Question-Board & Approval-Queue.
3. **Nativer Rust-Runner & Hot-Load-Plugin-UI (`@itsaplan/runner` + `hotplug.rs`):** ✅ Erledigt: 8 CLI-Presets + 9. `opencode`-Preset in `runner_engine.rs` (inkl. persistente Custom-/External-Runner aus `orchestrator.rs`, die sich in allen Pfaden — Hub, WebUI, Task-Engine — mergen), Queue-Polling mit `ensure_worker_loop` (Boot-Start in `lib.rs`, Claim → Execute → Auto-Commit, Pause, `max_workers` 1..8, Prioritäten), HMAC-Verifizierung, Session-Resume-Args, Model-Override (`--model` für Built-ins, `{{MODEL}}`-Platzhalter für Custom-Runner). Es fehlen nur noch: Schedules (Cron/State-Trigger), Multi-Step-Workflows und die vollständige WebUI-Runner-Verwaltung über die TSK-Seite hinaus.
4. **Memory-Erweiterungen (`hippo-memory` + `mcp-memory-service` + `open-second-brain` + `bitterbot`):** Es fehlen Strength/Half-Life-Decay, `outcome --good/--bad`, `why`-Explainability, kausale Graph-Kanten (`causes`/`fixes`/`contradicts`/`supersedes`), `X-Agent-ID`-Scoping, Git-History-Learning, Standing Practices & Confirmed-Rule-Promotion, plus direkte UI-Anbindung in `MemoryCenter`, `MemoryBrainGraph`, `MemoryDreaming`.
5. **Code Graph + AOCI (`graphicle` + `aoci-code` + `hyperfide`):** Echte Call-Edge-Analyse, `neighbors`, `shortest_path`, `affected_by`, `survey`, `routes`, `why`, `test-impact`, Git-Hook-Generator, vollständiger 4-Dateien-AOCI-Index inkl. `aoci.database.txt` & Governance-Validator sowie UI-Integration in `CodeGraph.tsx`.
6. **Dolt-Versionierung (`dolt`):** Echte Branches (`create`/`checkout`/`delete`), 3-Wege-Merge + Konflikt-UI, Tags, `restore`/`checkout` (Time-Travel) und komplette UI-Integration als Tab in `KnowledgeVault.tsx`.
7. **Unified Hub API + MCP (`/api/hub/*`, `/mcp`, `/api/openapi.json`):** ✅ Kern erledigt: 351 MCP-Tools (u. a. `recall_memory`/`save_memory`/Shared-Skills für Remote-Agents über Streamable HTTP, Orchestrator-Tools `orchestrator_status`/`agent_upsert`/`runner_upsert` + Pipeline-Tools `team_build`/`task_create`/`task_assign`/`task_review`/`task_push`/`pipeline_status`). Es fehlen noch: per-Agent API-Keys mit Read-Only-Scope-Rotation (Teilweise via `/api/v1/admin/agent-keys`), ausgehende HMAC-Webhooks, Multi-Channel-Notifications (SMTP, Telegram, Slack, Discord) und der System-Doctor-Ausbau.
8. **UI-Verschmelzung:** Jede neue View muss HiveDocks exakte Komponenten, `fluent.css`-Tokens, `--app-page-gutter`, `NavigationSearch` (`Ctrl+K`), `LanguageSwitcher` und konsistente Seiten-Header nutzen — kein einziger fremd wirkender Screen.

### Orchestrator & Multi-Agent-Pipeline (neu, `orchestrator.rs`)
- **Persistente Agent-Roster:** `AgentConfig` (Rolle, Modell, Runner, Skills, System-Prompt, Memory-Binding, Permissions) in SQLite (`orchestrator.sqlite3`), überlebt Neustarts; CRUD über Hub-MCP (`agent_upsert`/`agent_delete`/`orchestrator_status`) + WebUI-Tab „Team & Pipeline".
- **Custom-/External-Runner:** `CustomRunner` (cli = lokales Binary, remote = HTTP-MCP-Endpoint); CLI-Runner mergen sich in `runner_presets()` und werden damit überall konsumierbar (Hub, WebUI, Task-Engine).
- **Auto-Team-Build:** `team_build` aus Repo-Pfad und/oder Plan-Text erzeugt deterministisch Planner + N Worker (1..8) + Reviewer + Pusher — jeder mit Rollen-System-Prompt, Clean-Skills, Permissions und Memory aktiviert; idempotent pro Team-ID.
- **Pipeline-Lifecycle:** `open → assigned → running → in_review → approved → pushed` (mit `rejected`/`failed` → Rework, `cancelled` als Off-Ramp). Invarianten: **genau 1 Task pro Agent** (Zuweisung blockiert bei aktiver Task), **Review-Gate** (Pusher committed nur `approved`), Auto-Review-Enqueue bei Worker-Erfolg, Reviewer-Verdikt via `task_review` (Agent oder Operator), Push-Branch optional pro Team (`push_branch`).
- **Task-Engine-Anbindung:** Zugewiesene Tasks laufen über `tsk_engine` (Sandbox-Tier, Policy, Git-Worktree-Isolation, Auto-Commit); `build_agent_command` löst jetzt über `runner_engine::find_preset` auf (alle 9 Presets + Custom-Runner statt nur 4 hartcodierter CLIs) mit Model-Override.

---

## 4. Architektur-Übersicht (Zielbild)

### Server & Auth (Single Login)
- **URL:** `https://hive.untouched.dev` (Traefik `websecure` + Let's Encrypt)
- **Secret:** `/srv/workspace/secrets/hivedock/api_key` (`chmod 600`) → Docker Secret `/run/secrets/hivedock_api_key`
- **Auth-Typen (alle über denselben `AuthManager`):**
  - Master-API-Key (Admin)
  - WebUI Session-Cookie (`HttpOnly; SameSite=Lax; Secure`)
  - Per-Agent API-Keys (optional `read_only`, `X-Agent-ID`-Zuordnung)
  - E-Mail-Login-Versand an `bkg@eysho.info` über `dms:25`

### Unified Hub Endpoints
- `GET  /api/health` — Öffentlicher Liveness-Check
- `POST /api/auth/{login,logout,send-key}`, `GET /api/auth/status`
- `GET  /api/openapi.json` — OpenAPI-Spezifikation für alle REST-Endpunkte
- `GET  /api/events` — Sequenzierter SSE-Event-Stream (Tasks, Claims, Attempts, Agents, Drift, Approvals, Memory, IPC Channels)
- `POST /api/invoke/:cmd` — Typisierte WebUI-RPC-Brücke
- `POST /api/hub/context` — One-Call Pre-Answer-Kontext (Knowledge Preamble + SkillCorpus + Memory Recall + AOCI FRAS)
- `GET  /api/hub/health` — Hub-Capabilities & Readiness
- `POST /api/hub/code/fras` — AOCI FRAS 4-Dateien-Index & Validierung
- `POST /mcp` — Streamable-HTTP MCP-Server (einziger Zugangspunkt für alle Runner & Coding-CLIs)

### SQLite-Datenbanken (unter `/data/.config/agent-manager/`)
- Bestehendes HiveDock-Ledger (Telemetry, Memory L1–L3, Dreaming, MCP-Logs, Usage)
- `skillcorpus.db` — Corpus, Sources, Safety Patterns, Runs, Lifecycle/Gain-Metriken
- `code-graph.db` — Code Nodes, Call/Import/Defines Edges, Cited Memories, AOCI Metadata
- `vault-history.db` — Dolt-artige Branches, Commits, Tags, Snapshots, Merge-Konflikte
- `fleet-specs.db` — Specs, Verification Runs, Sandboxed Tasks, Templates, Worktrees
- `workspace.db` — Projects, Issues (`HIVE-42`), Subtasks, Checklists, Links, Labels, Cycles, Initiatives, Pods, Messages, Claims, Decision Cards, Approvals, Workflows, Schedules, Webhooks, Agents, Runs, API Keys, Durable Event Log

---

## 5. Phasenweise Produktions-Umsetzung

| Phase | Fokus | Konkrete Module / Dateien | Verifikation |
|---|---|---|---|
| **Phase 1** | **15-Sprachen-i18n-System & Design-System-Angleichung** | `frontend/src/i18n/` (`de`, `en`, `zh-CN`, `zh-TW`, `es-ES`, `fr`, `it`, `pt-BR`, `tr`, `ru`, `uk`, `id`, `ko`, `ar`, `fa`), `accept-language.ts`, Cookie `HIVEDOCK_LOCALE`, RTL (`ar`/`fa`), Namespace-Kataloge, Parity-Test; `SkillCorpus.tsx`, `KnowledgeVault.tsx`, `CodeGraph.tsx`, `FleetSpecs.tsx`, `LoginScreen.tsx`, `ServerFilePickerModal.tsx` vollständig auf `useTranslation` & `fluent.css`-Tokens umstellen. | `npm run test:i18n`, `npm run frontend:check`, RTL- & Locale-Switch-Check |
| **Phase 2** | **Memory-Engine-Upgrade + Dolt-Versionierung + Knowledge Vault** | `src-tauri/src/hippo_engine.rs` (Strength, Half-Life-Decay, `outcome --good/--bad`, `why`, Git-History-Learning, Standing Practices, Confirmed-Rule-Promotion, kausale Graph-Kanten, `X-Agent-ID`-Scoping); Ausbau `src-tauri/src/dolt_versioning.rs` (Branches, Checkout, Tags, 3-Wege-Merge, Konfliktlösung, Time-Travel `AS OF`); UI-Tabs in `KnowledgeVault.tsx` (Docs, Preamble, Health, Dolt-History, Question Board, Mirror/Import) + Integration in `MemoryCenter.tsx`. | `cargo test` (hippo, dolt, knowledge_vault), UI-Check |
| **Phase 3** | **Code Intelligence & Vollständiges AOCI-CODE** | Ausbau `src-tauri/src/code_graph.rs` (echte Call-Edges, `neighbors`, `shortest_path`, `affected_by`, `survey`, `routes`, `why`, `test-impact`, Anchors/Koordinations-Score, Git-Hook-Installer); neues `src-tauri/src/aoci.rs` (`aoci.txt`, `aoci.meta.txt`, `aoci.code.txt`, `aoci.database.txt`, Governance-Validator); Ausbau `CodeGraph.tsx` (Graph/Impact/AOCI/Memories/Review-Tabs). | `cargo test` (code_graph, aoci), Validator-Test auf eigenem Repo |
| **Phase 4** | **Projekt-, Issue-, Pod-, Approval- & Task-System (`know2plan` + `commonly` + `tsk-tsk`)** | Neues `src-tauri/src/workspace_board.rs` (Projects, Issues `HIVE-42`, Subtasks, Checklists, Links, Labels, Custom Fields, Cycles, Initiatives, Pods, Messages, `@mention`-Routing, Claims, Catch-Up, Decision Cards, Action-Review & Approval-Queue, Task-Templates mit `{{PROMPT}}`, Task-Chaining, Git-Worktree & optionale Docker-Sandbox, Branch-Diff/Merge-Review); neue WebUI-Seiten `WorkspaceBoard.tsx` (Kanban/Tabelle/Timeline/Kalender) & `AgentPods.tsx` + Navigation in `App.tsx`. | `cargo test` (workspace_board, worktree-sandbox), `frontend:check` |
| **Phase 5** | **Nativer Rust-Runner, Hot-Load-Plugins, Workflows, Schedules & Webhooks** | Neues `src-tauri/src/runner_engine.rs` (8 CLI-Presets aus `@itsaplan/runner`, Polling + HMAC-Push-Listener, AG-UI Live-SSE-Streaming, Session-Resume, Concurrency-Pool); Ausbau `src-tauri/src/hotplug.rs` (Manifest-Validation, Live-Reload, Invoke-Logs); neues `src-tauri/src/workflows_schedules.rs` (Multi-Step-Workflows, Cron/State-Schedules, HMAC-signierte Webhooks, Delivery-Log, Multi-Channel-Notifications via SMTP/`dms`, Telegram, Slack, Discord); WebUI `AgentsRunners.tsx` + Erweiterung `FleetSpecs.tsx`. | `cargo test` (runner_engine, hotplug, workflows_schedules), Preset-/HMAC-Tests |
| **Phase 6** | **Unified Hub API, Streamable-HTTP MCP, Multi-Key Auth, Doctor & Docker-Rollout** | Ausbau `src-tauri/src/hub_mcp.rs` (vollständige MCP-Tool-Suite über alle 6 Säulen + `/api/hub/*` + `/api/openapi.json` + sequenziertes Event-Log); Erweiterung `src-tauri/src/auth.rs` (per-Agent API-Keys, Read-Only-Scope, Rotation); neues `src-tauri/src/doctor.rs` (DB, Traefik/HTTPS, SMTP, MCP-Hub, Docker/Git, Pricing, Runner-Status); vollständiger Test-Durchlauf, `docker compose up -d --build` & E2E-Verifikation gegen `https://hive.untouched.dev`. | `npm test`, `cargo test`, `docker compose up -d --build`, HTTPS/MCP/Auth E2E-Tests |

---

## 6. Offene Entscheidungen vor Start
1. Passt die **6-Säulen-Struktur** und **Phase 1 → Phase 6** Reihenfolge?
2. Sollen **Docker-Sandboxes** (`tsk-tsk`) im `hivedock-webui`-Container standardmäßig deaktiviert bleiben (nur Git-Worktree-Isolation) oder optional über gemounteten Docker-Socket / separaten Sandbox-Host aktiviert werden?
3. Starten wir sofort autonom mit **Phase 1 → Phase 6** inklusive Tests und finalem Docker-Rollout?

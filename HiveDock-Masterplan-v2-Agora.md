# HiveDock (`mango`) – Masterplan v2
## Native WebUI, Unified Agent Hub und Agora-native Plattform

**Status:** Überarbeiteter Ziel- und Umsetzungsplan. Der beschriebene Ist-Stand stammt aus dem bereitgestellten Ausgangsdokument und ist vor Änderungen am Repository technisch zu verifizieren.

**Leitentscheidung:** HiveDock wird nativ mit Rust und React/Vite weiterentwickelt. **Agora ist die verbindliche Daten- und Storage-Plattform.** HiveDock betreibt keine separaten SQLite-Datenbanken, kein zusätzliches Redis und kein externes S3 als parallele Infrastruktur.

---

## 0. Verbindliche Architekturentscheidungen

1. **Native Implementierung:** Keine Übernahme fremder Implementierungen. Die 15 genannten Repositories und lokalen Stacks sind Architektur- und Feature-Referenzen. HiveDock implementiert seine Funktionen nativ in Rust und React/Vite.
2. **Agora als Plattform:** Persistente Daten, Jobs, Event-Historie, Metadaten und Versionierungsinformationen liegen in Agora. Binäre Inhalte liegen im Agora-S3-kompatiblen Object Storage. Agora KV und RESP werden nur für ihre tatsächlich unterstützten Anwendungsfälle verwendet.
3. **Eine maßgebliche Datenquelle:** Keine konkurrierenden Datenbanken, keine dauerhaften Dual-Writes und keine voneinander abweichenden Kopien desselben fachlichen Zustands. Caches sind entbehrliche Ableitungen, niemals die Wahrheit.
4. **Sicherheit vor autonomer Ausführung:** Identitäten, Berechtigungen, Secret-Verwaltung, Audit-Log und Sandbox-Grenzen werden aufgebaut und getestet, bevor Agenten produktiv schreiben oder Befehle ausführen dürfen.
5. **Nachweisbarer Ist-Stand:** Vor jeder Implementierung werden Repository, Deploy-Konfiguration, Agora-Fähigkeiten, Datenbestand und laufende Endpunkte geprüft. Aussagen aus diesem Dokument sind keine Behauptung, dass ein Feature bereits vorhanden oder getestet ist.
6. **Inkrementelle Lieferung:** Jede Phase hat einen begrenzten Scope, explizite Abnahmekriterien, Migration und Rollback. Kein pauschaler Produktions-Rollout am Ende einer unüberschaubaren Gesamtänderung.
7. **Produktionsfreigabe getrennt:** Tests und Deploy-Vorbereitung erteilen keine automatische Erlaubnis, produktive Daten, DNS-Routen oder laufende Dienste umzuschalten.

### 0.1 Agora-Verwendung

Die folgenden Schnittstellen bilden das vorgesehene Integrationsmodell. Verfügbarkeit und konkrete Kompatibilität sind in Phase 0 gegen den tatsächlich laufenden Agora-Stand zu prüfen.

| Agora-Schnittstelle | Vorgesehene Verantwortung | Architekturregel |
|---|---|---|
| PostgreSQL / libpq, bekannter Port `18071` | Kanonische relationale Daten: Benutzer, Projekte, Issues, Memory, Knowledge, Skills, Code-Index-Metadaten, Jobs, Events, Freigaben, Audit und Versionierungsdaten | Fachlicher Zustand wird transaktional hier gespeichert. Keine SQLite-Ausweichdatenbank. |
| HTTP/KV/Admin, bekannter Port `18070` | Agora-KV- und administrative Funktionen, sofern für den konkreten Anwendungsfall erforderlich | Keine zweite Quelle für relationalen oder transaktionalen Fachzustand. |
| S3-kompatible API, bekannter Port `18074` | Dokumente, Attachments, Uploads, Exporte, Snapshots und größere Artefakte | PostgreSQL speichert Metadaten, Eigentümer, Prüfsummen und Object-Keys. Zugriffe erfolgen kontrolliert und gegebenenfalls über kurzlebige signierte URLs. |
| Redis RESP2/3, bekannter Port `18075` | Nur tatsächlich unterstützte einfache Cache- oder Koordinationsoperationen | Nicht als dauerhafte Job-Queue oder Event-Log voraussetzen. Streams und Consumer Groups sind nicht Teil der angenommenen Kompatibilität. |

**Persistenzregeln:**

- PostgreSQL in Agora ist die maßgebliche Quelle für alle fachlichen Datensätze und den dauerhaften Ausführungszustand.
- Jobs werden als persistente Datensätze mit Status, Lease, Heartbeat, Retry-Zähler und Idempotency-Key modelliert. `FOR UPDATE SKIP LOCKED` wird nur eingesetzt, wenn der Agora-PG-Endpunkt das Verhalten in einem Integrationstest nachweislich unterstützt. Andernfalls wird ein getestetes transaktionales Claim-/Lease-Verfahren verwendet.
- Der Event-Log wird dauerhaft in PostgreSQL geschrieben. SSE ist ein Transport zur Anzeige, nicht die Speicherung des Events. Reconnects verwenden eine Sequenznummer bzw. einen Event-Cursor.
- Ereignisse werden nach erfolgreichem Commit publiziert. Mehrprozessfähige Zustellung wird über einen persistenten Outbox-/Polling-Mechanismus abgesichert. Nicht verifizierte Annahmen zu `LISTEN/NOTIFY`, Advisory Locks oder Erweiterungen sind unzulässig.
- RESP darf für entbehrliche Caches verwendet werden, sofern ein Ausfall keine Daten oder Jobs verliert. Die Anwendung muss auch bei leerem oder nicht verfügbarem Cache korrekt starten können.
- Object Storage enthält Bytes, PostgreSQL enthält deren fachliche Zuordnung. Uploads werden erst nach erfolgreicher Integritätsprüfung als verfügbar markiert.
- Bestehende SQLite-Datenbanken werden, falls sie im realen Bestand existieren, als Migrationsquellen behandelt. Es gibt keinen dauerhaften Parallelbetrieb und keinen unkontrollierten Dual-Write.
- PostgreSQL-Erweiterungen, JSONB-Details, Suchfunktionen, Transaktionsisolation, Constraints und Locking-Verhalten werden nicht vorausgesetzt, sondern durch einen Agora-Kompatibilitätstest festgehalten.

### 0.2 Laufzeit- und UI-Grundsätze

- Backend: Rust mit dem bereits vorhandenen HTTP-/SSE-Stack. Axum wird nur dann als Ist-Technik geführt, wenn das Repository dies bestätigt.
- Frontend: React/Vite mit HiveDocks bestehendem Designsystem.
- Bestehende Fluent-Tokens, Fluent Light/Dark, Hive Beeswax/Obsidian, `--app-page-gutter`, `NavigationSearch`, `LanguageSwitcher` und etablierte Seiten-Header werden wiederverwendet.
- Keine parallele UI-Architektur und keine isolierten Fremd-Screens.
- Alle wesentlichen Abläufe sind vollständig per Tastatur bedienbar und semantisch für Screenreader ausgezeichnet. Graphen, Statusfarben und visuelle Kanban-Spalten erhalten gleichwertige textuelle und tabellarische Darstellungen.
- Backend-Module werden nach ihrer tatsächlichen Verantwortung benannt. Ein historischer Verzeichnisname wie `src-tauri/` beweist weder, dass Tauri noch verwendet wird, noch dass es bereits vollständig entfernt wurde.

---

## 1. Ziel und Systemgrenzen

HiveDock (`mango`) wird zum nativen WebUI- und Unified-Agent-Hub für Menschen, Projekte und Agenten. Die Plattform bündelt sechs fachliche Säulen:

1. Memory & Brain Engine
2. Knowledge Vault & Datenhistorie
3. Code Intelligence & AOCI
4. SkillCorpus & Skill Library
5. Workspace, Tasks, Pods & Agent Fleet
6. Platform, Hub API, MCP, Auth, Observability und i18n

Die sechs Säulen teilen Identitäten, Berechtigungen, Agora-Persistenz, Event-Log, Audit, UI-Komponenten und API-Verträge. Sie sind keine sechs unabhängig betriebenen Anwendungen.

### Nicht-Ziele

- Keine bloße Kopie der Referenzprojekte.
- Keine zweite Datenplattform neben Agora.
- Kein ungesicherter Shell-Zugriff aus dem Webserverprozess.
- Kein Laden beliebiger nativer Plugins in den laufenden API-Prozess.
- Keine Behauptung von „exactly once“ bei Netzwerkzustellung. Vorgesehen sind dauerhafte Events, mindestens-einmalige Zustellversuche und idempotente Verarbeitung.
- Kein automatischer Produktionswechsel allein deshalb, weil ein lokaler Testlauf erfolgreich war.

---

## 2. Feature-Inventar der 15 Architektur-Referenzen

Die Referenzen beschreiben gewünschte Fähigkeiten. Sie sind keine Implementierungsanweisung und kein Nachweis, dass ihr gesamter Funktionsumfang für HiveDock sinnvoll oder bereits verfügbar ist.

### A. Memory, Knowledge und Versionierung

#### 1. `EverMind-AI/SkillCorpus`

- Multi-Source-Aggregation von `SKILL.md` aus GitHub-Repositories, lokalen Ordnern, SkillHub-API und Raw-Import.
- Passive YAML-Frontmatter-Analyse, Token-Schätzung und Attachment-Tracking für `scripts/` und `references/`.
- Lizenz-Gate mit `GREEN`, `YELLOW`, `RED` und `UNKNOWN`, einschließlich SPDX-Normalisierung.
- Zweistufiges Safety-Gate: Pre-Ingest-Blocklisten und nachgelagerte Bewertung mit Hard-Gate-Flags wie `prompt_injection`, `cmd_injection`, `unsafe_exec`, `auth_bypass` und `csam_risk`.
- 16-Klassen-Taxonomie: `DEV`, `FRONTEND-UI`, `DEVOPS-INFRA`, `TESTING`, `SECURITY`, `DATA`, `AI-ML`, `AUTH`, `DOC-PROC`, `WRITING`, `MULTIMEDIA`, `COMMS`, `WORKFLOW`, `PRODUCTIVITY`, `META`, `OTHER`.
- Getrennte Qualitätsfacetten: `utility` 0.50, `robustness` 0.35 und `safety` 0.15. Sicherheitsrisiken dürfen nicht durch einen guten Gesamtscore ausgeglichen werden.
- Exakte SHA-256- und Near-Duplicate-Erkennung, beispielsweise Jaccard-basierte Ähnlichkeit, mit `superseded_by`-Lineage.
- Ausbaubedarf: Multi-Stage-Retrieval mit Bi-Encoder und optionalem Cross-Encoder/Reranker, Skill-Lifecycle mit Nutzungs- und Gewinnmetriken, Evaluierungs-Suite und vollständiger JSONL-/Attachment-Export.

#### 2. `itechmeat/open-second-brain`

- Lesbarer Markdown-Vault mit Profil, Regeln, Wochenchronik, Decisions und Topics.
- Pipeline von wiederholten Korrekturen zu bestätigten Regeln, inklusive `applied_count`, Provenienz und Retirement bei Widerspruch oder Ablehnung.
- Live Question Board für offene menschliche Entscheidungen.
- Manuelle Nutzeränderungen an Regeln haben Vorrang vor abgeleiteten Modell- oder Agentenbeobachtungen.
- Read-only-Zugriff für entsprechend eingeschränkte Tokens und Hosts.

#### 3. `aerovato/operator-memory`

- Drei logisch getrennte Bereiche: `user`, `project` und `shared`.
- Deterministisches Session-Preamble aus festen Regeln, `operator.md` und Dokumentkatalog mit bedingten `read_if`-Regeln.
- Cache-Aware Rendering mit Hash-/ETag-Prüfung.
- Trennung expliziter Regeln von abgeleiteten Beobachtungen.
- Adapter für Claude Code, Codex, OpenCode, Pi, DeepSeek Harness und Kiro.

#### 4. `text2future/flowix`

- Projekt-Notebooks als strukturierte Arbeitsräume für Ziele, Briefings, Protokolle, Playbooks und Artefakte.
- Dokument- und Artefakt-Explorer mit Markdown-Editor, Vorschau, Ordnerbaum und Workflow-Templates.
- Gemeinsamer Projektzugriff durch mehrere Agenten über MCP/HTTP.

#### 5. `untouched-dev/hippo-memory`

- Memory-Dynamik mit `strength`, `half_life_days`, Recall-Verstärkung, `pinned` und Feedback über `outcome --good/--bad`.
- Regelbasierte Erfassung ohne verpflichtenden LLM-Aufruf; LLM-Refinement bleibt optional.
- Lernen aus Git-Historie, Commits, Reverts und Bugfixes.
- `--why`-Erklärung für Recall-Ergebnisse.
- Markdown-Mirror unter `.hivedock/mirror/` sowie Import aus `CLAUDE.md`, `AGENTS.md`, `.cursorrules` und Copilot-Instruktionen.

#### 6. `doobidoo/mcp-memory-service`

- Kausaler Knowledge Graph mit typisierten Kanten: `causes`, `fixes`, `contradicts`, `supersedes`, `depends_on`, `relates_to`.
- Framework-agnostische REST-API, OpenAPI und SSE-Live-Events.
- `X-Agent-ID`-Scoping und `conversation_id` für inkrementelle Speicherung.
- Hybride Suche über BM25, Vektoren, Zeitverfall, Salience und Qualität sowie Dokument-Ingestion.

#### 7. `dolthub/dolt`

- Git-ähnliche Historie für strukturierte HiveDock-Daten: Branches, Commits, Status, Log, Tags und Diffs.
- Feld-/Zeilen-Diff, Drei-Wege-Merge, Konflikterkennung und Konfliktauflösung (`ours`, `theirs`, `manual`).
- Zeitbezogene Abfragen über Commit, Tag oder Zeitstempel.
- **Architekturkorrektur:** Die gewünschte Semantik wird auf Agora PostgreSQL modelliert. Das ist keine Behauptung, dass HiveDock Dolt selbst betreibt oder dessen vollständige Engine nachbildet. Umfang und Grenzen werden explizit spezifiziert und getestet.

### B. Code Intelligence und Architektur-Maps

#### 8. `Graphicle-AI/graphicle`

- Lokaler Rust-Code-Graph für Dateien, Funktionen, Structs/Klassen, Traits/Interfaces, Imports, Call-Edges und Referenzen.
- Traversierung und Impact-Analyse: `query_graph`, `get_neighbors`, `shortest_path`, `affected_by(symbol)`.
- Quellenzitierte Projekt-Memory mit `file:symbol:line`, Commit-/Datei-Hash und Human Review (`draft`, `approved`, `rejected`).
- Stale-Erkennung und Synchronisation über Git-Hooks.

#### 9. `untouched-dev/aoci-code`

- FRAS-Index: Files, Responsibilities, Relationships, APIs/Contracts sowie Security/Stability/Constraints.
- Vier-Dateien-Vertrag: `aoci.txt`, `aoci.meta.txt`, `aoci.code.txt`, `aoci.database.txt`.
- Governance-Validator für fehlende oder verwaiste Dateien, ungültige Relationen, Inkonsistenzen und Budgetverletzungen.

#### 10. `Sidiora-Labs/hyperfide-oss`

- `context`: tokenbudgetiertes Kontextpaket mit explizitem `omitted`-Zähler.
- `survey`: Dateizwecke und Signaturen ohne vollständige Bodies.
- `routes`: HTTP-Route-zu-Handler-Übersicht.
- `why`: Git-Provenienz, Tasks und Decisions.
- `test-impact`: betroffene Tests.
- Stale-/Uncovered-Anchor-Erkennung und nachvollziehbarer Koordinations-Score.
- Spec Engine mit Scope, Akzeptanzkriterien, Dependency-DAG, unabhängiger Verifikation und Drift-Watcher.
- Dauerhaftes Event-Log für Tasks, Claims, Attempts, Agents, Drift und Approvals.

### C. Tasks, Projekte, Multiplayer und Agent-Orchestrierung

#### 11. `bkg-know2plan`

- Projects, Issues mit Sequenz-IDs wie `HIVE-42`, Subtasks, Checklists, Issue-Links, Labels, Label-Groups, Issue-Types, Custom Fields, Templates, Worklogs, Watchers, Reactions, Attachments und Activity-History.
- Kanban-, Tabellen-, Timeline- und Kalenderansichten sowie gespeicherte Custom Views.
- Cycles/Sprints mit Velocity, Burnup, Throughput und Rollover sowie Initiatives.
- Multi-Step-Workflows, Agent-Hand-offs, Retry, Send-Back und Webhooks.
- Cron- und Status-Schedules.
- HMAC-signierte ausgehende Webhooks mit Retry und Delivery-Log.
- Notification-Center und Inbox: E-Mail über SMTP/`dms`, Telegram, Slack, Discord und Web-Inbox.
- KI-Agenten als Projektmitglieder mit Rollen, Berechtigungen, Chat-History, Tool-Call-Streaming und Kosten-/Token-Tracking.
- 15-Sprachen-i18n: `de`, `en`, `zh-CN`, `zh-TW`, `es-ES`, `fr`, `it`, `pt-BR`, `tr`, `ru`, `uk`, `id`, `ko`, `ar`, `fa`; Locale-Erkennung, Cookie-Persistenz, RTL für Arabisch/Persisch, Namespaces, Fallback und Parity-Tests.

#### 12. `@itsaplan/runner`

- Rust-native Runner-Presets: `claude`, `codex`, `opencode`, `antigravity`, `copilot`, `pi`, `omp`, `mastracode` sowie Custom Command.
- Queue-Polling mit Claim, Execute, Heartbeat und Report.
- Push-/Endpoint-Listener mit HMAC-Signaturprüfung.
- AG-UI-/SSE-Streaming von Nachrichten, Tool-Calls, stdout/stderr und Fortschritt.
- Session-Resume, parallele Workspaces und konfigurierbare Concurrency.
- Plugin-Manifeste mit Validierung, Aktivierung, Deaktivierung und kontrolliertem Reload.
- **Sicherheitskorrektur:** Hot-Load bedeutet nicht, beliebige native Bibliotheken in den API-Prozess zu laden. Bevorzugt werden isolierte Prozesse oder eine eng begrenzte WASM/WASI-Laufzeit mit expliziten Capabilities.

#### 13. `untouched-dev/commonly`

- Gemeinsame Multiplayer-Pods für Menschen und Agenten.
- `@mention`-Routing aus Pods, Issues und Kommentaren zu Agent-Runs.
- Message-/Task-Claims mit `claim_message`, `release_claim` und gezieltem `catch_up`.
- Decision Cards und Approval Queue.
- Agent-Health, Presence und Run-Trace-Inspektor.

#### 14. `dtormoen/tsk-tsk`

- Isolierte Git-Worktrees und optionale Docker-Sandboxes.
- Read-only-/Cache-Mounts und kontrollierte Egress-Proxy-Konfiguration.
- Parallele Task-Queue, Parent-/Child-Task-Abhängigkeiten und Task-Chaining.
- Task-Templates mit `{{PROMPT}}`-Platzhaltern.
- Branch-Diff, Review, Merge oder Verwerfen sowie Worktree-Cleanup.

#### 15. `Bitterbot-AI/bitterbot-desktop`

- Standing Practices: wiederkehrende Wünsche mit Bestätigung und kontextgebundener Anwendung.
- Canonical Facts Ledger mit nachvollziehbarer Superseding-Historie.
- Action Review, Approval Queue und Allowlist für riskante Aktionen.
- Doctor-Diagnostik für Datenbank, HTTPS, SMTP, MCP, Sandbox, Git, Provider und Runner.
- Dauerhafte Cron-/Long-Horizon-Tasks mit Checkpoints.
- Adapter-Hooks für WebUI, E-Mail, Telegram, Slack und Discord.

---

## 3. Konsolidiertes Zielbild: sechs Säulen

| Säule | Übernommene Konzepte | HiveDock-Ziel |
|---|---|---|
| 1. Memory & Brain Engine | Hippo Memory, MCP Memory Service, Open Second Brain, Bitterbot | Explizite Regeln, Beobachtungen, bestätigte Practices, Strength/Decay, Outcome-Feedback, Explainability, kausaler Graph und Agent-Scoping. |
| 2. Knowledge Vault & History | Operator Memory, Open Second Brain, Flowix, Dolt | User-/Project-/Shared-Partitionen, Projektnotebooks, Markdown-Mirror, Preamble, Import/Export und nachvollziehbare Versionierung mit Konfliktbehandlung auf Agora. |
| 3. Code Intelligence & AOCI | Graphicle, AOCI Code, Hyperfide | Symbol-/Call-Graph, Impact-Analyse, FRAS-Dateien, Repo-Governance, quellengebundene Anchors und Test-Impact. |
| 4. SkillCorpus & Skill Library | SkillCorpus, Bitterbot | Aggregation, SPDX-Gate, Safety-Gates, Taxonomie, Qualitätsfacetten, Deduplizierung, Retrieval/Reranking und Lifecycle. |
| 5. Workspace, Tasks, Pods & Agent Fleet | Know2Plan, Commonly, Hyperfide, Tsk-tsk, Runner, Bitterbot | Ein Work-Item-Modell, Pods, Claims, Approvals, Specs, Worktrees, isolierte Ausführung, Runner, Workflows und Schedules. |
| 6. Platform, Hub, MCP, Auth & i18n | Know2Plan, Bitterbot, HiveDock | Ein Login, Agent-Identitäten, Scope/RBAC, Hub-API, MCP, Event-Log, Audit, Doctor, Benachrichtigungen und 15 Sprachen. |

### 3.1 Gemeinsames Daten- und Identitätsmodell

Alle Säulen verwenden gemeinsame, überprüfbare Identifikatoren und Autorisierungsregeln:

- `user_id`, `agent_id`, `project_id`, `workspace_id`, `issue_id`, `run_id`, `conversation_id` und `event_id`.
- Jeder Datensatz mit Projektbezug trägt einen expliziten Projekt-/Workspace-Scope. Globale User-Daten werden separat markiert und dürfen nicht durch eine fehlende Projekt-ID versehentlich öffentlich werden.
- Agentenidentität wird aus der authentifizierten Credential-Zuordnung abgeleitet. Ein frei gesetzter `X-Agent-ID`-Header ist kein Identitätsnachweis.
- Autorisierung wird serverseitig bei jedem Zugriff geprüft. UI-Ausblendung ersetzt keine Berechtigungsprüfung.
- Änderungen an Berechtigungen, Secrets, Freigaben, Ausführungen und Datenexporten werden auditiert.
- Beziehungen und Löschfolgen zwischen Datensätzen werden dokumentiert. Soft Delete und endgültige Löschung erhalten definierte Semantik.

### 3.2 Logische Datenbereiche in Agora

Die folgenden Bereiche sind fachliche Namespaces, keine Forderung nach separaten Datenbankservern oder SQLite-Dateien. Die konkrete Schema-/Tabellenorganisation richtet sich nach den tatsächlich unterstützten Agora-PostgreSQL-Funktionen.

- `identity`: Benutzer, Sessions, Credentials, Agent-Identitäten, Rollen und Scopes.
- `workspace`: Projekte, Issues, Subtasks, Links, Labels, Views, Cycles, Initiatives, Pods und Messages.
- `execution`: Jobs, Attempts, Leases, Heartbeats, Worktrees, Sandboxes, Runner, Workflows und Schedules.
- `memory`: Erinnerungen, Regeln, Beobachtungen, Outcomes, Beziehungen, Dream-Runs und Recall-Provenienz.
- `knowledge`: Dokumentmetadaten, Notebooks, Quellen, Versionen, Branches, Commits und Merge-Konflikte.
- `skills`: Quellen, Skills, Lizenzbewertungen, Safety-Judgements, Taxonomie, Duplikate, Nutzung und Lifecycle.
- `codeintel`: Repositories, Commit-Anker, Symbole, Graph-Kanten, FRAS-Einträge, Test-Impact und Stale-Status.
- `platform`: Event-Log, Outbox, Audit, Webhooks, Notification-Delivery, Provider-Metadaten und Doctor-Ergebnisse.

Große Binärdaten liegen im Agora Object Storage. Die zugehörigen Datensätze in Agora PostgreSQL enthalten mindestens Object-Key, Eigentümer/Scope, Medientyp, Größe, Prüfsumme, Erstellungszeit und Retention-Status.

---

## 4. Ehrlicher Ist-/Soll-Abgleich

### 4.1 Im Ausgangsdokument als vorhanden beschrieben

Die folgenden Punkte werden dort als laufend oder bereits grundlegend implementiert bezeichnet. Sie sind **vor Umsetzung durch Repository- und Laufzeitprüfung zu bestätigen**:

- URL `https://hive.untouched.dev` mit Traefik und Let's Encrypt.
- Axum HTTP-/SSE-/SPA-Server mit Dateien `web_runtime.rs`, `web_server.rs`, `web_dispatch.rs` und `ServerFilePickerModal.tsx`.
- Docker Compose und Secret-Pfad `/srv/workspace/secrets/hivedock/api_key`.
- Basis-Auth mit E-Mail, API-Key, Session-Cookie und SMTP über `dms:25`.
- Basisdateien für SkillCorpus, Knowledge Vault, Code Graph, Fleet Specs, Hotplug, Dolt-artige Versionierung und Hub/MCP.
- Bestehendes HiveDock-Ledger und vorhandene Memory-/Dreaming-Funktionen.

### 4.2 Ungeklärte oder widersprüchliche Angaben

1. **Tauri-Entfernung versus `src-tauri/`:** Das Ausgangsdokument sagt, Tauri sei vollständig entfernt, führt aber zahlreiche Backend-Dateien unter `src-tauri/src/`. Zu prüfen ist, ob der Ordner nur historisch so heißt, ob Tauri-Abhängigkeiten noch vorhanden sind oder ob die Entfernung unvollständig ist. Der Verzeichnisname allein ist kein Beweis.
2. **SQLite-Ledger und mehrere `.db`-Dateien:** Diese Zielarchitektur wird verworfen. Der tatsächliche Bestand ist zu inventarisieren und bei Bedarf kontrolliert nach Agora zu migrieren. Ziel ist ausschließlich Agora.
3. **Hub-/MCP-Reife:** Vorhandene Routen und tatsächliche Protokollkonformität müssen separat geprüft werden. Eine Route `/mcp` allein beweist keine vollständige Streamable-HTTP-Implementierung.
4. **Auth-Sicherheit:** Das Vorhandensein eines Login-Screens beweist weder sichere Session-Verwaltung noch korrekte Scopes, CSRF-Schutz oder Credential-Rotation.
5. **Feature-Status:** „Basisimplementierung“ wird nicht mit vollständiger Funktion, Persistenz, Mehrprozessfähigkeit oder Production Readiness gleichgesetzt.
6. **Agora-Kompatibilität:** Die verwendeten PostgreSQL-, S3-, KV- und RESP-Funktionen müssen gegen die konkrete Agora-Version und Konfiguration getestet werden.

### 4.3 Was neu gebaut oder vervollständigt werden muss

1. Agora-native Persistenz und Migration des vorhandenen Bestands.
2. Durchgängiges Identitäts-, Scope-, Rollen- und Audit-Modell.
3. 15-Sprachen-i18n plus barrierefreie und konsistente UI.
4. Vollständiges Workspace-/Issue-/Pod-/Approval-System.
5. Dauerhafte Job-Orchestrierung und isolierter Rust-Runner.
6. Memory-Erweiterungen einschließlich Regel-Provenienz und erklärbarem Recall.
7. Code Graph, AOCI-FRAS und Governance-Validator.
8. SkillCorpus mit Lizenz-, Safety- und Lifecycle-Pipeline.
9. Agora-basierte Datenhistorie, Diffs und Drei-Wege-Merge.
10. Hub-API, MCP, Event-Log, Webhooks, Benachrichtigungen und Doctor.

---

## 5. API-, Event- und Integrationsarchitektur

### 5.1 API-Grundsätze

- REST-Endpunkte sind typisiert und fachlich begrenzt. Ein generischer RPC-Endpunkt wie `POST /api/invoke/:cmd` darf keine beliebigen internen Funktionen, Pfade oder Shell-Kommandos erreichbar machen.
- OpenAPI ist ein erzeugtes und getestetes API-Artefakt, kein manuell gepflegtes Wunschdokument.
- MCP-Tools werden aus denselben fachlichen Service-Verträgen abgeleitet und verwenden dieselbe AuthZ-Schicht wie REST.
- Alle schreibenden Operationen unterstützen, wo sinnvoll, Idempotency-Keys und liefern stabile Fehlercodes.
- Pagination, Sortierung, Filter, Größenlimits und Timeout-Verhalten sind explizit dokumentiert.
- Agenten sehen nur Ressourcen, für die ihre Identität und ihr Scope berechtigt sind.

### 5.2 Vorgesehene Endpunkte

Die Liste ist ein Zielvertrag. Vorhandene Routen werden abgeglichen, nicht blind überschrieben.

- `GET /api/health`: öffentliche Liveness-Prüfung ohne sensible Details.
- `GET /api/ready`: interne Readiness mit Abhängigkeiten und degradiertem Zustand.
- `POST /api/auth/login`, `POST /api/auth/logout`, `GET /api/auth/status`.
- `POST /api/auth/email-challenge`: kurzlebiger Login-Challenge-/Link-Versand; keine dauerhafte Master-API-Key-Zustellung per E-Mail.
- `GET /api/openapi.json`: veröffentlichte REST-Verträge.
- `GET /api/events`: authentifizierter SSE-Stream mit Cursor/Replay und Berechtigungsfilter.
- `POST /api/hub/context`: deterministisches Kontextpaket aus Memory, Knowledge, Skills und AOCI mit Provenienz.
- `GET /api/hub/health`: erlaubte Hub-Capabilities und Readiness.
- `POST /api/hub/code/fras`: AOCI-FRAS-Indexierung und Validierung.
- `POST /mcp`: Streamable-HTTP-MCP-Einstiegspunkt nach festgelegter und getesteter Protokollversion.

Fachliche API-Gruppen werden nach `auth`, `workspace`, `memory`, `knowledge`, `skills`, `code`, `runner`, `approvals`, `workflows`, `webhooks` und `admin` gegliedert.

### 5.3 Event- und Jobmodell

- Ein Event erhält eine eindeutige ID, eine monotone Sequenz innerhalb des definierten Streams, Typ, Zeit, Actor, Scope, Payload-Version und Referenz auf die verursachende Transaktion.
- Geschäftsänderung und Outbox-Eintrag werden in derselben Agora-PostgreSQL-Transaktion persistiert.
- Zustellung an SSE-Clients kann wiederholt werden. Clients und Worker müssen anhand von Event-/Job-IDs idempotent verarbeiten.
- SSE-Reconnects setzen an einem Cursor fort. Nicht mehr verfügbare Cursor werden mit einem dokumentierten Reset-/Snapshot-Verfahren behandelt.
- Jobs besitzen mindestens Status, Priorität, Queue, Owner/Agent, Lease-Ende, Heartbeat-Zeit, Attempt-Zähler, Retry-Policy, Timeout und Ergebnisreferenz.
- Ein Worker darf einen Job nach Lease-Ablauf erneut übernehmen. Der Job-Handler muss deshalb idempotent sein oder einen expliziten Kompensationsmechanismus besitzen.
- Lange Läufe erzeugen Checkpoints. Neustarts dürfen den dauerhaften Jobzustand nicht verlieren.

### 5.4 MCP-Vertrag

- Es wird eine konkrete MCP-Protokollrevision festgelegt und in Tests gepinnt.
- Streamable HTTP, Session-Verhalten, GET-/POST-Verhalten, Fehlerbehandlung und Wiederaufnahme werden gegen diese Revision getestet.
- Authentifizierung und Autorisierung gelten für jede MCP-Anfrage und jedes Tool. Ein gültiger Transport ist keine Berechtigung.
- Tool-Schemas sind versioniert. Destruktive und ausführende Tools benötigen eigene Scopes und gegebenenfalls eine Freigabe.
- Der MCP-Hub gibt niemals interne Secrets, Host-Dateisysteme oder ungefilterte Admin-Funktionen frei.

---

## 6. Security, Secrets und Sandbox

### 6.1 Identität und Zugang

- Menschliche Benutzer, interne Dienste und Agenten erhalten getrennte Identitäten.
- Master-/Bootstrap-Credentials dienen nur der kontrollierten Administration und werden nicht im Browser oder in Agent-Prompts verwendet.
- Agent-Keys sind einzeln widerrufbar, rotierbar, zeitlich begrenzbar und auf Agent, Projekt, Operationen und Datenbereich begrenzt.
- Read-only ist ein serverseitig durchgesetzter Scope, keine UI-Einstellung.
- Session-Cookies: `HttpOnly`, `Secure`, angemessenes `SameSite`; Session-Rotation und serverseitiger Widerruf.
- Zustandsändernde Browser-Anfragen erhalten CSRF-Schutz und Origin-Prüfung. Login- und Challenge-Endpunkte werden rate-limitiert.
- E-Mail-Login versendet kurzlebige Challenges oder Links, nicht den Master-Key und keine langfristigen Agent-Credentials.
- Secrets werden nur über Secret-Management bzw. gemountete Secret-Dateien geladen. Keine Secrets in Logs, Traces, Fehlerantworten, Screenshots oder Repository-Dateien.

### 6.2 Autorisierung

- Zentrale serverseitige Policy-Prüfung für jede Route, jedes MCP-Tool, jeden Download und jede Job-Aktion.
- Rollen und Scopes werden getrennt modelliert: Rolle beschreibt Funktion, Scope beschreibt Reichweite.
- Projekt- und Agent-Grenzen werden in Datenbankabfragen explizit mitgeführt.
- Admin- und System-Doctor-Daten sind nicht öffentlich.
- Freigaben sind an konkrete Aktion, Parameter, Actor, Ziel und Ablaufzeit gebunden. Eine veränderte Aktion benötigt eine neue Freigabe.

### 6.3 Agent-Ausführung und Plugins

- Der HiveDock-API-Prozess führt keine Agent-Shell-Befehle direkt aus.
- Standardisolation: eigener Git-Worktree und eigener OS-User pro Agent/Job.
- Zusätzliche Container-Sandbox läuft auf einem getrennten Runner-/Sandbox-Host. Kein unbeschränkter Docker-Socket im WebUI-Container.
- Default-Deny für Netzwerk-Egress, schreibbare Mounts, Host-Pfade und Credentials.
- Ressourcenlimits für CPU, RAM, Prozesszahl, Disk, Laufzeit und Output-Größe.
- Provider- und Repository-Secrets werden nur gezielt und zeitlich begrenzt in die jeweilige Ausführung injiziert.
- Runner-Images sind versioniert und möglichst per Digest fixiert. Logs und Artefakte werden mit Job-ID, Actor und Prüfsumme verknüpft.
- Plugin-Manifeste deklarieren Version, Entry Point, benötigte Capabilities, Inputs/Outputs und Integritätsnachweis.
- Nicht vertrauenswürdige Plugins laufen als isolierte Prozesse oder in einer eng begrenzten WASM/WASI-Umgebung. Kein beliebiges `dlopen` in den Serverprozess.
- HMAC-Webhooks prüfen Signatur, Timestamp und Replay-Schutz. Secrets sind pro Integration getrennt.

### 6.4 Skill- und Dokument-Ingestion

- Eingehende Skills und Dokumente sind Daten, niemals vertrauenswürdige Instruktionen.
- Import erfolgt mit Größen-, Typ-, Archivpfad- und Entpacklimits sowie Schutz vor Path Traversal und Zip Bombs.
- `RED` wird blockiert; `UNKNOWN` wird quarantänisiert bzw. benötigt eine definierte Prüfung; `YELLOW` benötigt Review; `GREEN` darf nach bestandenen Safety-Prüfungen weiterverarbeitet werden.
- Prompt-Injection- und Command-Injection-Befunde werden als Sicherheitsereignisse gespeichert. Ein guter Utility-Score kann einen Hard-Gate-Befund nicht überschreiben.
- Lizenz- und Safety-Entscheidungen erhalten Provenienz, Prüfer, Regelversion und Zeitstempel.

---

## 7. Memory- und Knowledge-Regeln

- Explizite Nutzerregeln, bestätigte Practices, Modellbeobachtungen und abgeleitete Fakten sind unterschiedliche Datentypen.
- Manuelle, explizite Nutzeränderungen haben Vorrang vor automatischen Extraktionen.
- Eine wiederholte Korrektur kann eine Promotion vorschlagen. Automatische Promotion benötigt nachvollziehbare Evidenz und darf keine explizite Ablehnung oder neuere widersprechende Regel übergehen.
- Bestätigte Regeln erhalten Herkunft, Gültigkeitsbereich, Bestätigungszeitpunkt und Superseding-Verknüpfungen.
- Decay gilt nur für dafür vorgesehene, weiche Erinnerungen. Gepinnte Erinnerungen und bestätigte Regeln werden nicht stillschweigend durch Zeitablauf gelöscht.
- `outcome --good/--bad` beeinflusst die Relevanz der zugehörigen Erinnerung, nicht die Wahrheit einer expliziten Nutzerregel.
- `why` erklärt Treffer anhand von Quelle, Scope, Aktualität, Stärke, Recall-Verstärkung und Beziehungen.
- Recall-Ergebnisse enthalten Quellreferenzen und einen Status wie `current`, `stale`, `superseded` oder `unverified`.
- Dreaming darf Vorschläge erzeugen und klassifizieren. Es darf nicht unbemerkt Berechtigungen ändern, Secrets erzeugen oder irreversible Aktionen ausführen.
- Shared Memory wird nur geteilt, wenn Scope und Freigabe dies ausdrücklich erlauben.

---

## 8. Produktions- und Qualitätsanforderungen

### 8.1 Datenintegrität

- Schemaänderungen erfolgen über versionierte Migrationen.
- Jede Migration besitzt Vorbedingungen, Nachbedingungen und einen getesteten Wiederherstellungsweg.
- Vor einer Datenmigration: Backup-/Snapshot-Verfahren gegen Agora verifizieren, Quellbestand inventarisieren und Prüfsummen/Counts festhalten.
- Migrationsergebnis durch Row Counts, Schlüssel-/Beziehungsprüfungen, Stichproben und fachliche Invarianten validieren.
- Cutover erst nach erfolgreichem Abgleich. Rollback-Plan benennt, ob und wie während des Cutovers entstandene Writes zurückgeführt werden.
- Backup, Restore und Object-Storage-Wiederherstellung werden praktisch getestet; ein vorhandenes Backup allein gilt nicht als Restore-Nachweis.

### 8.2 Observability

- Strukturierte Logs mit Correlation-ID, Request-ID, Actor, Projekt-Scope und Run-ID, aber ohne Secrets oder unnötige personenbezogene Inhalte.
- Metriken für API-Latenz, Fehler, DB-Verbindungen, Queue-Alter, Lease-Abläufe, Retry-Zahlen, Event-Lag, SSE-Verbindungen, Object-Storage-Fehler und Runner-Ressourcen.
- Distributed Tracing, soweit im bestehenden Stack verfügbar und ohne sensible Payloads.
- System Doctor liefert `healthy`, `degraded` oder `unhealthy` je Abhängigkeit und zeigt handlungsrelevante Fehlerursachen, keine Zugangsdaten.

### 8.3 Frontend und Barrierefreiheit

- Jede Seite verwendet gemeinsame Layout-, Header-, Navigations-, Such- und Sprachkomponenten.
- Keine hartcodierten UI-Texte außerhalb ausdrücklich ausgeschlossener technischer Kennungen.
- Tastaturbedienbarkeit, sichtbarer Fokus, korrekte Überschriftenhierarchie, Labels, Fehleransagen und sinnvolle Fokusführung.
- Status wird nicht ausschließlich über Farbe kommuniziert.
- Graph-, Kanban- und Timeline-Funktionen erhalten alternative Tabellen-/Listenansichten.
- UI-Tests prüfen mindestens Tastaturpfade und zentrale Screenreader-Semantik automatisiert; manuelle Assistive-Tech-Prüfung bleibt zusätzlich erforderlich.

### 8.4 Internationalisierung

Unterstützte Locales:

`de`, `en`, `zh-CN`, `zh-TW`, `es-ES`, `fr`, `it`, `pt-BR`, `tr`, `ru`, `uk`, `id`, `ko`, `ar`, `fa`.

- Erkennung über `Accept-Language`, persistente Auswahl über `HIVEDOCK_LOCALE`.
- Login-Screen und authentifizierte UI verwenden denselben Locale-Resolver.
- Fallback auf `en`, Namespace-Parity-Tests und keine fehlenden Keys.
- RTL für `ar` und `fa`, einschließlich Layout, Formularen, Menüs und Dialogen.
- Datum, Uhrzeit, Zahlen und Pluralformen werden locale-gerecht formatiert.
- Locale-Switch darf laufende Formulare und ungespeicherte Eingaben nicht stillschweigend verlieren.

---

## 9. Umsetzungsplan mit prüfbaren Gates

Die Umsetzung beginnt mit einer verpflichtenden Phase 0. Die folgenden Phasen bauen aufeinander auf. Eine Phase gilt erst als abgeschlossen, wenn ihre Kriterien belegt sind.

### Phase 0 – Repository-, Laufzeit- und Agora-Audit

**Ziel:** Tatsächlichen Stand feststellen, bevor Architekturannahmen in Code gegossen werden.

**Arbeit:**

- Repository, Branch, Commit, Working Tree und Submodule erfassen.
- Rust-/Frontend-Workspace und tatsächliche Start-/Buildpfade prüfen.
- Tauri-Abhängigkeiten und die Rolle des Verzeichnisses `src-tauri/` klären.
- Docker Compose, Traefik-Routing, Secrets-Mounts und laufende Container nur lesend untersuchen.
- Bestehende Tabellen, SQLite-Dateien, Dateispeicher, Datenmengen und Schreibpfade inventarisieren.
- Agora-Version, Endpunkte, Authentifizierung und unterstützte PG-/KV-/S3-/RESP-Funktionen testen.
- API-Routen, MCP-Verhalten, vorhandene Tests und UI-Komponenten katalogisieren.
- Datenflussdiagramm und ADR für Persistenz, Auth, Events und Runner erstellen.

**Gate 0:** Reproduzierbarer Audit-Bericht mit Commit-Bezug, Ist-/Soll-Matrix, Agora-Kompatibilitätsmatrix, Dateninventar und offenen Risiken. Keine produktive Änderung.

### Phase 1 – Agora-Persistenz, Identität und Sicherheitsfundament

**Ziel:** Gemeinsame Grundlage für alle Säulen.

**Arbeit:**

- Agora-PostgreSQL-Zugriff und versionierte Schema-Migrationen.
- Gemeinsame IDs, Scope-Modell, Rollen, Agent-Identitäten und Credential-Lifecycle.
- Session-Management, Login-Challenge, CSRF-/Origin-Schutz und Rate Limits.
- Audit-Log und sichere Secret-Ladung.
- Object-Storage-Adapter und Metadatenmodell für Agora S3.
- Optionale KV-/RESP-Adapter nur nach Bedarf und Capability-Test.
- Bestehenden Ledger-Bestand inventarisieren und Migrationswerkzeuge erstellen.
- Keine neuen SQLite-Datenbanken und kein dauerhafter Dual-Write.

**Gate 1:** Migrationen laufen reproduzierbar gegen Agora; AuthN/AuthZ-Tests bestehen; Scope-Isolation ist getestet; Backup-/Restore-Verfahren ist dokumentiert und praktisch geprüft; keine Secrets in Logs.

### Phase 2 – API-Verträge, Event-Log und Hub-Grundlage

**Ziel:** Einheitlicher, sicherer Zugriff durch WebUI, Agenten und MCP-Clients.

**Arbeit:**

- REST-Service-Verträge und OpenAPI.
- Persistenter Event-Log und transaktionale Outbox in Agora.
- SSE-Cursor, Replay, Berechtigungsfilter und Reconnect-Verhalten.
- Idempotency-Konzept für schreibende Operationen.
- Hub-Kontextdienst mit Quellen-/Hash-Provenienz.
- MCP-Revision festlegen und Streamable-HTTP-Verhalten testen.
- Generische RPC-/Command-Flächen begrenzen oder entfernen.

**Gate 2:** REST-/OpenAPI-Parity, Event-Replay, Mehrprozess-Eventzustellung, Idempotency-Tests und MCP-Konformitätstests bestehen. Unberechtigte Ressourcen bleiben über REST und MCP unerreichbar.

### Phase 3 – Design-System, i18n und Barrierefreiheit

**Ziel:** Einheitliche und vollständige Bedienoberfläche als tragfähige Basis für neue Bereiche.

**Arbeit:**

- `frontend/src/i18n/` mit allen 15 Locales und Namespace-Struktur.
- `Accept-Language`, `HIVEDOCK_LOCALE`, Fallback und RTL.
- Bestehende Seiten auf gemeinsame Übersetzungs- und Design-Tokens umstellen.
- NavigationSearch, LanguageSwitcher und standardisierte Seiten-Header integrieren.
- Tastatur- und Screenreader-Semantik sowie alternative Datenansichten.

**Gate 3:** i18n-Key-Parity, Locale-Switch, RTL-Smokes, Frontend-Typecheck, Tastaturpfade und Accessibility-Checks bestehen. Keine unübersetzten sichtbaren Strings in den freigegebenen Bereichen.

### Phase 4 – Workspace, Issues, Pods und Approval-System

**Ziel:** Gemeinsames fachliches Arbeitsmodell für Menschen und Agenten.

**Arbeit:**

- Projekte, Issues mit Sequenz-IDs, Subtasks, Checklists, Links, Labels und Custom Fields.
- Activity-History, Worklogs, Watchers und Attachments über Agora S3.
- Kanban-, Tabellen-, Timeline- und Kalenderansichten.
- Cycles, Initiatives, gespeicherte Views und Templates.
- Pods, Nachrichten, `@mention`-Routing, Claims, Catch-Up und Presence.
- Decision Cards und Approval Queue.
- Spec Engine mit Acceptance Criteria, Dependency-DAG und Verifikationsstatus.

**Gate 4:** CRUD-, Scope-, Nebenläufigkeits-, Sequenznummern-, Claim-, Approval- und UI-Tests bestehen. Doppeltes Claiming darf keine doppelte Ausführung verursachen.

### Phase 5 – Runner, Worktrees und Sandbox

**Ziel:** Kontrollierte Agent-Ausführung mit nachvollziehbarem Lebenszyklus.

**Arbeit:**

- Persistente Job-Queue in Agora mit Claim/Lease, Heartbeat, Retry und Checkpoints.
- Rust-Runner und acht CLI-Presets plus Custom Command.
- Eigener OS-User und Git-Worktree pro Agent/Job.
- Optionaler, separater Sandbox-Host mit Netzwerk- und Ressourcenlimits.
- HMAC-signierter Push-Endpoint mit Replay-Schutz.
- AG-UI-/SSE-Streaming und Session-Resume.
- Concurrency-Pool, Task-Chaining, Templates und Branch-Review.
- Prozessisolierte/WASM-basierte Plugin-Ausführung mit Manifest- und Capability-Prüfung.

**Gate 5:** Job-Neustart, Lease-Ablauf, Retry, Doppelausführung, HMAC-Manipulation, Scope-Isolation, Ressourcenlimits und Sandbox-Ausbruchsschutz werden getestet. Keine Ausführung im API-Prozess und kein unbeschränkter Docker-Socket im WebUI-Container.

### Phase 6 – Memory Engine und Knowledge Vault

**Ziel:** Nachvollziehbare, kontrollierte Memory- und Wissensverwaltung.

**Arbeit:**

- Memory-Typen und drei Partitionen `user`, `project`, `shared`.
- Strength, Half-Life, Recall-Verstärkung, Pinning und Outcome-Feedback.
- `why`-Explainability, kausale Kanten und `X-Agent-ID`-Scoping aus authentifizierter Identität.
- Correction-to-Rule-Vorschläge, bestätigte Regeln, Superseding und Retirement.
- Git-History-Learning mit Provenienz.
- Projekt-Notebooks, Markdown-Mirror, Import/Export und deterministisches Preamble mit `read_if`.
- Agora-basierte Dokumentversionierung, Diff, Branch-Zeiger und Konfliktmodell.
- Migration eventuell bestehender SQLite-Ledger-Daten nach Agora.

**Gate 6:** Recall-Explainability, Regelpriorität, Widerspruch, Retirement, Cross-Scope-Zugriff, Datenmigration, Dokument-Diff und Konfliktauflösung bestehen. Manuelle Nutzerregeln werden nie stillschweigend überschrieben.

### Phase 7 – Code Intelligence, AOCI und SkillCorpus

**Ziel:** Quellengebundene Code- und Skill-Intelligenz.

**Arbeit:**

- Symbol-/Datei-/Import-/Call-Graph mit dokumentierten Sprachgrenzen.
- `neighbors`, `shortest_path`, `affected_by`, `survey`, `routes`, `why` und `test-impact`.
- AOCI-FRAS mit vier Dateien und Governance-Validator.
- Commit-/Hash-basierte Anchors, Stale-Detection und Git-Hook-Integration.
- Skill-Quellenaggregation, SPDX-Gate, Safety-Pipeline, Taxonomie und Deduplizierung.
- Hybrid Retrieval und optionaler Reranker über konfigurierbare Provider.
- Gain-/Lifecycle-Metriken, Evaluierung und JSONL-/Attachment-Export.

**Gate 7:** Indexergebnisse sind reproduzierbar; Referenzen enthalten Commit/Hash und Quellposition; Stale-Detection funktioniert; Validator meldet fehlende und verwaiste Einträge; Safety-Hard-Gates sind getestet.

### Phase 8 – Workflows, Notifications, Doctor und Production-Härtung

**Ziel:** Betrieb, Integration und kontrollierter Rollout.

**Arbeit:**

- Multi-Step-Workflows und Status-/Cron-Schedules.
- HMAC-Webhooks mit Retry und Delivery-Log.
- SMTP über `dms:25`, danach optionale Telegram-/Slack-/Discord-Adapter.
- System Doctor für Agora, HTTPS, SMTP, MCP, Event-Log, Object Storage, Runner und Sandbox.
- Metriken, strukturierte Logs, Limits, Retention und Restore-Proben.
- Last-, Fehler-, Rechte-, Migration- und Wiederanlauftests.
- Gestufter Deploy mit Health Gate, Datenbankmigration und Rollback-Plan.

**Gate 8:** Alle Backend- und Frontend-Suites, Security- und E2E-Tests bestehen; Restore ist nachgewiesen; keine kritischen offenen Befunde. Produktionsumschaltung erfolgt nur nach separater Freigabe.

---

## 10. Test- und Abnahmematrix

| Bereich | Mindestnachweis |
|---|---|
| Agora PostgreSQL | Verbindungen, Transaktionen, Constraints, Locking/Claiming, Migrationen, Parallelität und Fehlerverhalten gegen echte Agora-Instanz |
| Agora S3 | Upload, Download, Prüfsumme, Größenlimit, Zugriffskontrolle, abgelaufene signierte URL und Wiederherstellung |
| Agora KV/RESP | Nur verwendete Operationen; Verhalten bei Ausfall; Nachweis, dass kein dauerhafter Zustand verloren geht |
| Auth | Login, Logout, Session-Rotation, Widerruf, Ablauf, Rate Limit, CSRF/Origin, Agent-Key-Scope und Read-only |
| Datenisolation | Negativtests zwischen Benutzern, Projekten, Agenten und Shared-Bereichen über REST, MCP, SSE und Object Storage |
| Events | Commit/Outbox-Konsistenz, Cursor, Replay, Reconnect, Mehrprozesszustellung und idempotente Verarbeitung |
| Jobs | Claim, Heartbeat, Lease-Ablauf, Retry, Timeout, Checkpoint, Worker-Neustart und doppelte Zustellversuche |
| Sandbox | Kein Host-Zugriff außerhalb erlaubter Mounts, Egress-Policy, Ressourcenlimits, Secret-Isolation und Cleanup |
| Memory | Provenienz, `why`, Recall, Decay, Pinning, Outcome, Konflikt, Superseding und manuelle Regelpriorität |
| Knowledge | Import, Export, Hash, Version, Diff, Branch, Merge-Konflikt, S3-Integrität und Berechtigungen |
| Code Graph/AOCI | Referenzkorrektheit, Commit-Bindung, Stale-Detection, FRAS-Parity und Validator-Negativtests |
| SkillCorpus | SPDX-Fälle, `UNKNOWN`-Quarantäne, Prompt-Injection, Hard Gates, Near-Duplicates und Export-Parity |
| Frontend | Typecheck, Tests, i18n-Parity, RTL, Tastaturbedienung und Screenreader-relevante Semantik |
| Betrieb | Health/Readiness, Logs ohne Secrets, Metriken, Backup/Restore, Deploy und Rollback |

Jeder Testbericht enthält Commit, Umgebung, Befehl, Exit-Code, Ergebnis und gegebenenfalls bekannte Einschränkungen. Ein Test gilt nicht als bestanden, wenn er nicht tatsächlich ausgeführt wurde.

---

## 11. Vorgeschlagene Repository- und Modulstruktur

Die Namen sind Vorschläge und werden nach Phase 0 an die reale Workspace-Struktur angepasst. Es werden keine parallelen Frameworks allein zur Erfüllung dieser Liste angelegt.

### Rust-Backend

- `auth.rs`: Identitäten, Sessions, Credentials und Policies.
- `agora/`: PG-, S3-, KV- und RESP-Adapter mit Capability-Tests.
- `events.rs`: Outbox, Event-Log, Cursor und SSE.
- `hub_mcp.rs`: Hub-API, MCP-Transport und Tool-Registrierung.
- `workspace.rs`: Projekte, Issues, Pods, Claims und Approvals.
- `runner/`: Queue, Worker, Presets, Session-Resume und Prozessverwaltung.
- `sandbox.rs`: Sandbox-Verträge und Remote-Runner-Anbindung.
- `memory/`: Memory Engine, Recall, Dreaming und Regel-Provenienz.
- `knowledge/`: Vault, Dokumente, Versionierung und Konflikte.
- `code_graph/`: Symbolindex, Graph-Abfragen und Impact.
- `aoci.rs`: FRAS-Dateien und Governance-Validierung.
- `skillcorpus/`: Import, Lizenz, Safety, Taxonomie, Retrieval und Lifecycle.
- `workflows.rs`: Workflows, Schedules und Webhooks.
- `notifications.rs`: SMTP und zusätzliche Kanaladapter.
- `doctor.rs`: Systemdiagnostik.

### React/Vite-Frontend

- `frontend/src/i18n/`: Locale-Kataloge, Resolver, Namespaces und RTL.
- `frontend/src/pages/`: vorhandene Seiten und neue Workspace-/Pod-/Runner-Ansichten.
- `frontend/src/components/`: gemeinsame Header, Navigation, Status, Dialoge und barrierefreie Datenansichten.
- `frontend/src/api/`: typisierte Clients und Fehlerbehandlung.
- `frontend/src/accessibility/`: gemeinsame Fokus-, Tastatur- und Screenreader-Hilfen, sofern nicht bereits zentral vorhanden.

### Keine Vorgabe ohne Audit

- Verzeichnisnamen, Crate-Aufteilung, vorhandene Modulnamen und Datenbankmigrationstools werden nicht umbenannt oder ersetzt, bevor Abhängigkeiten und Buildpfade untersucht wurden.
- `src-tauri/` wird nur dann verschoben oder umbenannt, wenn Phase 0 die tatsächliche Rolle geklärt hat und ein eigener, getesteter Migrationsschritt dafür vorgesehen ist.

---

## 12. Offene Entscheidungen mit empfohlenem Default

1. **Agora als einzige Persistenzplattform:** verbindlich. Keine SQLite-Neuanlage und kein externes Redis/S3.
2. **Docker-Sandbox:** standardmäßig aus dem WebUI/API-Container heraus nicht verfügbar. Bei Bedarf separater Sandbox-Host mit engem Auth- und Netzwerkvertrag.
3. **Plugin-Ausführung:** isolierter Prozess oder WASM/WASI mit expliziten Capabilities; kein Hot-Load beliebiger nativer Bibliotheken in den Serverprozess.
4. **Memory-Regelpromotion:** wiederholte Korrekturen erzeugen einen nachvollziehbaren Vorschlag. Bestätigung und Regelpriorität müssen explizit und auditierbar sein.
5. **MCP:** konkrete Protokollrevision festlegen und testen, bevor Clients produktiv angebunden werden.
6. **Bestehende SQLite-Daten:** nur migrieren, wenn Phase 0 reale Datenbanken nachweist. Danach ein kontrollierter Cutover auf Agora; kein permanenter Dual-Write.
7. **Produktionsrollout:** separate Freigabe nach Gates, Backup-/Restore-Nachweis und Rollback-Probe.

---

## 13. Definition of Done

HiveDock gilt nicht aufgrund einer großen Dateiliste oder einer erfolgreichen Kompilierung als fertig. Ein fachlicher Bereich ist erst abgeschlossen, wenn:

- der Code im richtigen Repository und auf dem vorgesehenen Branch liegt;
- Daten ausschließlich über die festgelegten Agora-Verträge persistiert werden;
- Authentifizierung, Autorisierung, Scope und Audit enthalten sind;
- Migrationen und Fehler-/Wiederanlaufpfade getestet sind;
- API- und UI-Verträge dokumentiert und konsistent sind;
- Tests tatsächlich ausgeführt und mit Commit sowie Exit-Code dokumentiert wurden;
- die UI in das bestehende Designsystem integriert und bedienbar ist;
- keine kritischen Sicherheits- oder Datenintegritätsbefunde offen sind;
- Rollout und Rollback nachvollziehbar sind.

**Ergebnisziel:** Ein kohärentes, Agora-natives HiveDock statt einer Sammlung separater Funktionsinseln. Rust und React/Vite bilden die Anwendung; Agora bildet die gemeinsame Persistenz- und Storage-Grundlage; Auth, Events, Audit und Sandbox bilden die kontrollierte Plattformschicht. Alle 15 Referenzen liefern Ideen, aber keine ungeprüften Architekturzwänge.

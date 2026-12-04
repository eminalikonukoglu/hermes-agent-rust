# Phase 0 · Ajan #1 — Hermes Feature Parity Envanteri

> **Doküman:** `docs/01-feature-parity.md` — PLAN.md §1'in (özellik kapsamı) koda dayalı doğrulaması.
> **Kaynak:** `base-hermes/` (orijinal Hermes Python kod tabanı; salt-okunur referans).
> **Yöntem:** İddia yok, sayım var — her sayı bir dosya/dizin referansıyla verilmiştir. Doküman metinlerine ("70+ tool, ~28 toolset" gibi) yalnızca koddan doğrulandığı yerde güvenilmiştir; uyuşmayanlar `Açık Sorular` bölümünde işaretlenmiştir.
> **Tarih:** 2026-12-04

---

## 1. Amaç ve Metodoloji

**Amaç:** HERMES RUST planının 1. maddesi ("Önce Hermes'in bütün özelliklerini kapsama al") için, dokümandan değil **koddan** çıkarılmış, dosya yollarıyla referanslı bir feature envanteri üretmek. Bu doküman diğer 9 ajanın (modül tasarımı yapan) ortak girdisidir.

**Metodoloji — neye baktım, nasıl saydım:**

| Adım | Ne yaptım | Nereden |
| --- | --- | --- |
| 1 | Kök `AGENTS.md` + alan `AGENTS.md` dosyaları (`agent/`, `tools/`, `gateway/`, `plugins/`, `cron/`, `skills/`, `tui_gateway/`, `web/`, `apps/desktop/`, `hermes_cli/`) — mimari sözleşmeler ve invaryantlar | `base-hermes/*/AGENTS.md` |
| 2 | Tool envanteri: `tools/registry.py::_TOOL_MODULES` (kayıt eden modül listesi) + her tool dosyasındaki `registry.register(name=…, toolset=…)` çağrılarının tek tek sayılması | `tools/registry.py`, `tools/*.py` |
| 3 | Toolset envanteri: `tools/toolsets.py::TOOLSETS` dict + `RETIRED_CORE_BUNDLES` + `CONFIGURABLE_TOOLSETS` + `_DEFAULT_OFF_TOOLSETS` | `tools/toolsets.py` |
| 4 | Gateway platformları: `hermes_cli/platforms.py::PLATFORMS` (çekirdek registry) + `plugins/platforms/*/adapter.py` dizinleri (plugin adapter'ları) | iki kaynak |
| 5 | Provider envanteri: `providers/base.py` (`ProviderProfile`) + `plugins/model-providers/` dizin sayımı | `providers/README.md` |
| 6 | Skills: `skills/` + `optional-skills/` altındaki `SKILL.md` dosya sayımı (glob) | — |
| 7 | Web/vision/TTS/STT/image/video sağlayıcı registry'leri ve plugin sağlayıcı dizinleri | `agent/*_registry.py`, `plugins/web/`, `plugins/image_gen/`, `plugins/video_gen/` |
| 8 | Ölçek: dizin başına `.py` / `.ts(.tsx)` dosya sayıları (PowerShell sayımı) | — |
| 9 | Feature yüzeyinin resmî listesi (ikincil çapraz kontrol): `website/docs/user-guide/features/*.md` | 56 sayfa |

**Kod ölçeği (dizin başına dosya sayısı):**

| Dizin | Dosya | Not |
| --- | --- | --- |
| `agent/` | 524 `.py` | turn fazları, compression, credential/aux katmanı, subagents, transports |
| `hermes_cli/` | 940 `.py` | CLI, config, gateway servis yönetimi, update pipeline, plugin yönetimi |
| `gateway/` | 440 `.py` | gateway yaşam döngüsü, adapter tabanı, session yönetimi, api-server |
| `tools/` | 279 `.py` | registry + 36 tool modülü + MCP client + connector'lar |
| `plugins/` | 307 `.py` | platform adapter'ları, model/web/image/video sağlayıcılar |
| `tui_gateway/` | 131 `.py` | TUI/desktop JSON-RPC backend (contracts + methods_*) |
| `cron/` | 69 `.py` | scheduler, job store, worker bootstrap |
| `terminal_backends/` | 49 `.py` | 6 backend + process registry + scope/teardown |
| `apps/desktop/src` | ~4.500 `.ts/.tsx` | Electron desktop uygulaması |
| `ui-tui/src` | ~490 `.ts/.tsx` | Ink tabanlı TUI |
| `speech/` | 33 `.py` | TTS/STT/voice-mode/wake-word |
| `browser/`, `acp_adapter/` | 16 + 22 `.py` | CDP tarayıcı runtime'ı; ACP editör sunucusu |
| `locales/` | 33 `.yaml` | 17 dil (af, ar, de, en, es, fr, ga, hu, it, ja, ko, pt, ru, tr, uk, zh, zh-hant) + TUI varyantları |
| `plugin-catalog/` | 2.849 `.yaml` | dış plugin keşif katalogu (40-hex SHA pin'li) |

---

## 2. Koddan Doğrulanmış Ana Sayılar (özet)

| Iddia (PLAN/doküman) | Koddaki gerçek | Referans |
| --- | --- | --- |
| "70+ kayıtlı tool" | `tools/registry.py::_TOOL_MODULES` = **36 modül**; bunlar **59 statik kayıt** yapar (14 kanban tool'u dahil). TOOLSETS'te adı geçen benzersiz tool: **62** (+ `tool_search`/`describe`/`call` köprüsü = ~65). Gerisi runtime'da: MCP sunucu tool'ları (`mcp-*` toolset'leri) ve plugin tool'ları (ör. `x_search`, `xai_video_edit/extend`, `a2a`, `spotify`). Tipik yüklü kurulum 70+; **kaynak kodda statik sayı ≈ 59–65** | `tools/registry.py`, `tools/toolsets.py` |
| "~28 toolset" | `TOOLSETS` dict = **49 statik giriş** + 2 `RETIRED_CORE_BUNDLES` + plugin/MCP toolset'leri. Konfigüratörde gösterilen `CONFIGURABLE_TOOLSETS` = **25** ("~28" iddiası muhtemelen bunun bir turu) | `tools/toolsets.py` L90–244, L650–676 |
| "25+ platform plugin" | `plugins/platforms/` = **21 adapter dizini**; `hermes_cli/platforms.py::PLATFORMS` = **14 çekirdek menü girişi** (cli, telegram, discord, slack, whatsapp, whatsapp_cloud, signal, bluebubbles, email, mattermost, matrix, webhook, api_server, cron); plugin-only platformlar: a2a, buzz, google_chat, irc, line, ntfy, photon, raft, simplex, sms, teams. Eşsiz ingress/adapter toplamı ≈ **23–25** | `hermes_cli/platforms.py`, `plugins/platforms/` |
| Model sağlayıcıları | **38 `ProviderProfile` plugin dizini** (`plugins/model-providers/`), 4 transport (`agent/transports/`: `chat_completions`, `codex*` (Responses), `anthropic` (native Messages), `bedrock`) | `providers/`, `agent/transports/` |
| Skills | **44 SKILL.md** paketli (`skills/`, 13 kategori) + **141 SKILL.md** opsiyonel (`optional-skills/`, 22 kategori) + `plugin-catalog/` = 2.849 plugin/skill girişi | glob sayımı |
| Terminal backend'leri | README "6 built-in": `local`, `docker`, `ssh`, `modal`, `daytona`, `vercel_sandbox` (+ plugin: Singularity/Apptainer) | `terminal_backends/` |
| Browser backend'leri | CDP (paketli Chromium), Lightpanda (`browser.engine: lightpanda`), cloud sağlayıcı (Browser Use/Browserbase benzeri), gerçek-profil (`browser.use_real_profile`), sandbox | `browser/` |

---

## 3. Modül Bazında Feature Envanteri (PLAN §1'in 18 alanı)

### 3.1 Agent Core — Tam yeniden implementasyon

**Hermes'te ne var** (`run_agent.py` + `agent/`):
- **Turn döngüsü:** `agent/conversation_loop.py::run_conversation` — tamamen senkron, `max_iterations` (varsayılan 500) + iteration budget (`agent/iteration_budget.py`) + grace call. Her faz ayrı dosya: `turn_preflight*`, `turn_iteration_prep`, `turn_request_assembly`, `turn_api_request/call/error`, `turn_response_intake/check`, `turn_empty_response`, `turn_tool_round/validation`, `turn_overflow`, `turn_truncation`, `turn_scripted_prelude` (ilk model çağrısından önce prompt içi tool çağrıları), `turn_context_compaction`, `turn_recovery` + `turn_recovery_autorecover` (tükenme sonrası bekle-tekrar merdiveni), `turn_retry_state`, `turn_stop_gates`, `turn_liveness`, `turn_usage`, `turn_final_response/finalizer/summary`.
- **Mesaj formatı:** OpenAI formatı (`role: system|user|assistant|tool`); reasoning içeriği `assistant_msg["reasoning"]` alanında taşınır. **Katı rol alternasyonu** invaryantı; `/steer` tek istisna (`assistant(tool_calls) → tool → user` yasal).
- **Prompt caching invaryantı ("sacred"):** konuşma boyunca sistem promptu bayt-dengede; tek onaylı bağlam mutasyonu compression. `agent/prompt_caching.py`, `prompt_cache_boundary/scope/routes/clock.py` — sağlayıcı cache yönetimi ayrı katman.
- **Interrupt/yönetim:** `interrupt_control.py`, `interrupt_scope.py`, estop, deadline (`deadline.py`, `tool_executor_deadline.py`), `output_budget_timeout.py`.
- **Compression:** iki katman — gateway oturum hijyeni (%85) ve agent `ContextCompressor` (%50, model-özgü override; sağlayıcı-kanıtlı overflow sonrası cooldown). Algoritma: eski tool sonuçlarını LLM'siz budur → sınır seçer → `auxiliary` modelle yapılandırılmış özet. `/compress` her yüzeyde. ~20 dosya: `context_compressor*.py`, `conversation_compression*.py`, `micro_compaction.py`, `native_compaction.py`.
- **Streaming:** `stream_delivery.py`, `stream_single_writer.py`, `stream_diag.py`, `stream_max_lifetime.py`; gateway tarafında `stream_consumer*.py` (7 modül) ve adaptör sözleşmesi (draft frame'ler prefix-stabil; final tüketicide).
- **Retry/fallback/hata sınıflandırma:** `error_classifier.py`, `fallback_cooldown.py`, `fallback_notice.py`, `retry_utils.py`, `turn_api_error.py`, `empty_response_guard.py`, `repetition_guard.py`, `bounded_response.py`.
- **Ek turn özellikleri:** MoA (`moa_loop.py`, `moa_alternation.py`), side-question (`side_question*.py`), oneshot modu (`oneshot.py`), subdirectory `AGENTS.md` ipuçları (`subdirectory_hints.py`), context files (`prompt_builder.py`, kap: `CONTEXT_FILE_MAX_CHARS`), structured output, checkpoint (`agent/checkpoints/`), transcript repair (`transcript_repair.py`), image replay/eviction (`image_replay.py`, `image_eviction_policy.py`), i18n (`agent/i18n*.py`).
- **AIAgent yapısı:** mixin kompozisyonu (`turn_facade.py`, `client_lifecycle.py`, `session_persistence.py`, `compression_facade.py`); `__init__` ~60 parametre (credentials, routing, callbacks, budget, credential pool…).

**Rust kapsam hedefi:** `hermes-agent` + `hermes-state` + `hermes-runtime`; yukarıdaki faz modelinin async Rust'ta karşılığı (PLAN §3'teki yaşam döngüsü). P0.

### 3.2 LLM Providers — Native adapter ekosistemi

- **Mimari:** `providers/base.py::ProviderProfile` — tek dataclass; auth, endpoint, client quirk'leri, istek-dönemi hook'ları (`get_hostname`, `prepare_messages`, `build_extra_body`, `build_api_kwargs_extras`, `supported_reasoning_efforts`, `fetch_models`, PKCE OAuth akışı `start_pkce_login`). Profil'ler plugin: `plugins/model-providers/<name>/`, registry `providers/__init__.py` lazy keşif, **last-writer-wins** (kullanıcı plugin'i bundled'ı ezebilir).
- **38 profil:** actual, ai-gateway, alibaba-coding-plan, alibaba, anthropic, arcee, azure-foundry, bedrock, commandcode, custom, deepinfra, deepseek, fireworks, gmi, google, huggingface, kilocode, kimi-coding, lmstudio, meta-ai, minimax, nebius-token-factory, nous, novita, nvidia, ollama-cloud, openai-codex, opencode-zen, openrouter, qwen-oauth, router, stepfun, tencent-tokenhub, upstage, vertex, xai, xiaomi, zai.
- **Transport'lar (`agent/transports/`):** `chat_completions` (OpenAI uyumlu), `codex` + `codex_app_server(+session, event_projector)` (Responses API / Codex runtime), `anthropic` (native Messages + thinking policy/replay), `bedrock` (AWS), `hermes_tools_mcp_server` (Hermes tools'larını MCP sunucusu olarak dışa açma).
- **Credential altyapısı:** credential pool (`credential_pool*.py`, 7 dosya: seçim, cooldown, timestamps, plugin, admin), secret scope (`agent/secret_scope.py` — multiplex'te fail-closed), vault (`vault_*.py`, keychain backend), credential sources (`credential_sources.py`, `agent/secret_sources/`), runtime credentials recovery.
- **Auxiliary (yan-LLM) katmanı:** `auxiliary_client.py::_resolve_auto_route` — curator/vision/embedding/title/session_search/compression her görev kendi `auxiliary:` route'unu sabitleyebilir; hooks (`pre_auxiliary_call/post_auxiliary_call`), fallback recovery, rate-limit backoff, health (~35 dosya).
- **Model metadata:** `agent/model_metadata.py` + `models_dev.py` (katalog), context uzunlukları, reasoning caps, pricing (`usage_pricing.py`), model family `gemini_model_family.py`.
- **Fallback zinciri + rate guard + subscription proxy** (`subscription_view.py`, `billing_*`).

**Rust kapsam hedefi:** `hermes-providers` + per-provider crate'ler (PLAN §4 listesiyle eşleşir: P0 altı — OpenAI, Anthropic, Google, OpenRouter, Ollama, OpenAI-compatible). ProviderProfile benzeri **tek noktadan deklaratif profil** deseni Rust'ta da korunmalı. P0.

### 3.3 Tool Runtime — Native tool execution

- **Registry:** `tools/registry.py::ToolRegistry` — `register()` (schema, handler, `check_fn` availability probe, `requires_env`, toolset, timeout, `max_result_size_chars`, `dynamic_schema_overrides`, `compat_args`, `deadline_floor`, `default_platforms`); TTL'li check_fn cache (~30 s) + flake grace; profil-scope'lu overlay; plugin override izni (`allow_tool_override`); MCP dinamic kayıt; **dispatch tek nokta** `handle_function_call`.
- **Sonuç sözleşmesi:** her handler JSON string döner; tek istisna multimodal zarf `{"_multimodal": true, "content": [...], "text_summary"}` (görüntü döndüren tool'lar).
- **Agent-seviyesi tool'lar** (`todo`, `memory`) `handle_function_call`'dan ÖNCE `agent/inline_tool_executors.py::INLINE_TOOL_EXECUTORS` tablosuyla yakalanır.
- **Güvenlik/onay:** `tools/approval*.py`, `approval_wrappers.py`, `approval_yolo.py`, `write_approval.py`, `url_safety.py`, `path_security.py`, `self_repo_guard.py`, `plugin_guard.py`, `hosted_tool_policy.py` (hosted scope'ta deny-by-default); ayrı `approval/` paketi (gate, floors, threat_patterns, smart, human_wait, provenance). Terminal onayı: tehlikeli komutlar için approval.
- **Limitler:** `tool_output_limits.py`, `tool_result_storage.py`, arg coercion/validation (`arg_coercion.py`, `arg_validation.py`), schema sanitizer, fuzzy match, escape drift autocorrect.
- **Tool search köprüsü:** yüzeysel schema büyükse `tool_search`/`describe`/`call` uçlarına katlanır (`tools/tool_search.py`, `schemas.py`).
- **Toolset seçimi:** `_select_tool_names` (enabled/disabled) — disabled SON uygulanır (kompozit olsa bile sıyırır); platform çözümleyici `_get_platform_tools` (kaydedilmiş liste, platform kompoziti, plugin toolset'leri, MCP, `agent.disabled_toolsets`).

**Rust kapsam hedefi:** `hermes-tools` + registry/scheduler/executor üçlüsü; JSON Schema doğrulama, paralel + dependency-aware çalıştırma, onay callback'leri, izin scope'ları. P0.

### 3.4 Memory — Çok katmanlı persistent memory

- **ABC + orkestratör:** `agent/memory_provider.py` (ABC) + `agent/memory_manager.py` — provider plugin'leri; kurulum `hermes memory setup` → `post_setup()`. Profil yaşam döngüsü hook'ları: `on_profile_created/renamed`.
- **Paketli sağlayıcı yok:** `plugins/memory/` bilinçli kapatıldı; mem0, honcho, supermemory, hindsight, openviking, holographic, byterover, retaindb → `plugin-catalog/*.yaml` + otomatik geçiş (`hermes_cli/memory_provider_migration.py`).
- **Model tool'u:** `tools/memory_tool.py` + `memory_tool_store.py` (kişisel notlar + kullanıcı profili); cron oturumları `skip_memory=True`.
- **Oturum hafızası:** `session_search` tool'u — FTS5 + LLM özetli çapraz-oturum geri çağrım (`tools/session_search_tool.py`); `agent/memory_context.py`, `memory_caller_scope.py`.
- **Kalıcılık:** `persistence/` (interface + `sqlite/` backend + `authority/`, `conversation/`, `gateway/`, `workers/`, `housekeeping/`); `session_persistence.py` (append-only satırlar), checkpoint'ler.
- **Bilgi kalıcılığı davranışı:** oturum sonu memory extraction + provider `on_session_end` her oturum kapanışında (turn, eviction, shutdown, TUI teardown) **sahip profilin scope'unda** çalışır; provider arka plan işleri `spawn_context_thread` (contextvars kopyalı).

**Rust kapsam hedefi:** `hermes-memory` (PLAN §6 beş katman: working/episodic/semantic/procedural/organizational). Hermes'te bugün: provider ABC + FTS5 session search + memory tool; "5 katmanlı" mimari Rust'ta **yeni tasarım** (parity değil, üstü hedef). P1.

### 3.5 Skills — Skills standardı uyumluluğu

- **İki yüzey:** `skills/` (**44 SKILL.md**, kategoriler: apple, autonomous-ai-agents, creative, devops, email, media, note-taking, productivity, research, social-media, software-development, web, index-cache) + `optional-skills/` (**141 SKILL.md**, 22 kategori; `hermes skills install official/<kategori>/<skill>` ile kurulur).
- **Format:** SKILL.md frontmatter (`name, description, version, author, license, platforms` OS gate, `metadata.hermes.*`); agentskills.io açık standardıyla uyum.
- **Tool'lar:** `skills_list`, `skill_view`, `skill_manage` (create/patch/delete; pin'li skill silinemez). **Budama yok**: skill-yükleme tool'larında `offset/limit` yasak.
- **Hub kaynakları:** `tools/skills_hub*.py` (8 dosya): official (`OptionalSkillSource`), github, clawhub, skillssh, models, search, install, sources.
- **Curator (skill yaşam döngüsü):** `agent/curator.py` + `curator_backup.py` — kullanım takibi (`tools/skill_usage.py`: use/view/patch count, stale/archive state, pinned), otomatik arşivleme (asla silmez), LLM incelemesi (auxiliary üzerinden), `hermes curator status|run|pause|…`, tar.gz yedek. Invaraint: yalnızca `created_by: "agent"` skill'lere dokunur.
- **Koruma:** `skills_guard*.py` (credential guard), `skills_ast_audit.py`, `skill_linter.py`, `skill_provenance.py`, `skill_lock.py`, `skill_bundles.py`, `skill_commands.py` (slash → user-message enjeksiyonu; sistem promptu asla bozulmaz).

**Rust kapsam hedefi:** `hermes-skills` (yükleme + registry + hub) + `hermes-learning` (curator + autogen; PLAN §8 akışı). P1.

### 3.6 Context Engine — Pluggable context management

- **Plugin ABC:** `agent/context_engine.py` — context-engine plugin'leri (`plugins/context_engine/`); aktif motor `context.engine` config'i (`compressor` varsayılan); motorun kendi runtime tool'ları olabilir (`context_engine` toolset).
- **Compression altyapısı:** yukarıda §3.1; ayrıca `context_pin.py`, `context_references.py` (uzun içerik → kaynak referansı), `context_breakdown.py`, `context_file_sources.py`, `cache_bounds.py`, `prompt_cache_*` (5 dosya), `context_default_record.py`.
- **Prompt assembly:** `agent/prompt_builder.py` (context files yalnızca startup'ta CWD'den, cap'li), `system_prompt.py` (bayt-stabil), `skill_preprocessing.py`.
- **Görsel/içerik bütçesi:** `vision_tools_history_budget.py` (embed edilen görüntüler tarih değil tek-shot payload; `vision.embed_target_bytes`, `max_calls_per_image`), `micro_compaction.py`.

**Rust kapsam hedefi:** `hermes-context` — PLAN §7 (dinamik montaj, aşamalı skill disclosure, semantic compression, token budget bölümleri). Hermes'te compression + cache + budama var; "token budget bölümleri" kısmı Rust'ta yeni. P1.

### 3.7 Browser — CDP + browser backends

- **Tool'lar (4, hepsi CDP):** `browser_exec` (ana arayüz; Python üzerinden CDP, browser-harness), `browser_cdp` (ham CDP), `browser_dialog`, `browser_vault` (vault oturum açmaları; varsayılan ertelenmiş).
- **CDP kaynak zinciri:** `browser/session.py::get_session_info` — operatör `BU_CDP_*` env > canlı `/browser connect` override > `BROWSER_CDP_URL` > `browser.cdp_url` > hibrit `::local` sidecar > **cloud sağlayıcı** (başarısızlık → local `fallback_from_cloud`) > local.
- **Local runtime:** `browser/launcher.py` (paketli Chromium; Lightpanda yalnızca `browser.engine: lightpanda`), her cache-key için tek tarayıcı (`--remote-debugging-port=0` + `DevToolsActivePort`), kalıcı profil desteği (`browser.user_data_dir`, Bot Desktop), gerçek-profil modu (`browser.use_real_profile` consent'li), sandbox modu (`session_sandbox.py`), desktop profili (`desktop_profile.py`).
- **Yaşam döngüsü/reaper:** her Chromium parent-first durdurulur, 0700 kayıt dizinine yazılır; kilitlenen sahibin tarayıcısı sonraki süreççe (pid + start-time + `--user-data-dir` argv kontrolüyle) temizlenir. `browser_supervisor*.py` (4 dosya), `supervisor_capture.py`.
- **Dashboard/desktop entegrasyonu:** desktop_ui'de in-app browser panesi (`drive_preview`, `desktop_preview` tool'ları).

**Rust kapsam hedefi:** `hermes-tool-browser` + `adapters/browser/` — CDP client (ör. `chromiumoxide`/`fantoccini`-tarzı), cloud backend arabirimi, profil/reaper davranışı. P1.

### 3.8 Terminal — Çoklu execution backend

- **6 çekirdek backend** (`terminal_backends/backends.py` tablosu): `local.py`, `docker.py` (+`docker_egress`, `docker_ownership`), `ssh.py` (+`remote_common`), `modal.py` (+`managed_modal` — serverless kalıcılık), `daytona.py`, `vercel_sandbox.py`. Plugin: Singularity/Apptainer (catalog).
- **Tool'lar:** `terminal` (arka plan da dahil: `terminal_tool_background.py`, `notify_on_complete` watcher), `process_manage` (durum, stdin, handoff, termination).
- **Process registry:** `process_registry*.py` (9 dosya) — ownership, checkpoint, WSL, wait-policy, heartbeat loop, teardown: **parent-first sinyal merdiveni** (SIGTERM parent → grace → snapshot survivors → SIGKILL; sistemd cgroup teardown en son).
- **Ortam:** tek env builder (`environments/local.py::build_subprocess_env`; `hermes/` altında `terminal_backends/env_passthrough.py`) — her çocuk spawn'ı bunu kullanır; `served_profile_child_env` hedef profil pinler; `strip_launch_profile_env`.
- **Sudo, macOS open, credential files, fd_wait, hosted scope, workspace paths.**

**Rust kapsam hedefi:** `hermes-tool-terminal` + `adapters/` — trait-tabanlı backend'ler (local/Docker/SSH v1; Modal/Daytona/Vercel P2), tokio process + cgroup/temizlik davranışları. P1.

### 3.9 MCP — Client + server

- **Client:** `tools/mcp/` — config, discovery, transport, registration (profil-scope'lu **trust kaydı**), content, errors, `mcp_oauth.py`, `mcp_elicitation_form.py`, `mcp_tool_agent.py`, `mcp_tool_discovery.py`. Tool'lar `mcp-<server>` toolset'lerinde dinamik kayıt; refresh periyodik; `hermes mcp(-serve)` komutu.
- **Server:** `agent/transports/hermes_tools_mcp_server.py` — Hermes tools'larını bir MCP sunucusu olarak dışa açar (`hermes mcp-serve`).
- **Bağlantı (connectors):** `tools/connectors/` paketi — hesap keşfi/çalıştırma/authorizasyon (`manage_connections` tool'u, `tools/connectors/live.py`, side-agent tool dropları).

**Rust kapsam hedefi:** `hermes-mcp` — Rust MCP SDK (client + server), trust/izin modeli, OAuth + elicitation. P1.

### 3.10 Multi-Agent — Paralel delegation

- **`agent/subagents/` (23 modül):** `spawn.py` (tek + batch; `delegation.max_concurrent_children` varsayılan 10), `background.py` (pool + slot_key), `batch.py` (`independent_completions` completion-unit modeli; `group` alanı), `routes.py` (per-task model/provider/profile routing; `delegation.backends.<name>`), `registry.py`, `worktree.py` (git worktree izolasyonu), `output_schema.py` (schema-validasyonlu sonuç; hata → `schema_valid:false` + ham metin), `continuation.py`, `resumable.py`, `live_log.py`, `progress.py`, `worker_ledger.py`, `redaction.py`.
- **Roller:** `leaf` (default; `delegate_task`/`clarify`/`memory`/`send_message`/`cronjob` yok) ve `orchestrator` (gated, `max_spawn_depth` varsayılan 1). Depth>0 her zaman senkron.
- **Heartbeat:** spawn'da `heartbeat=N` → delta output event'leri; her render yüzeyi bunu işlemek zorunda.
- **Kanban iş kuyruğu:** kalıcı SQLite tahta (`hermes_cli/kanban_db*.py`, 14+ dosya), dispatcher (gateway içi varsayılan, 60 s döngü; stale claim geri kazanımı; `failure_limit` sonrası otomatik blok; exit-78 sticky terminal-provider), `kanban_*` toolset'leri, multi-gateway, worker lanes, swarm, PR acceptance.
- **Hosted rooms:** `gateway/hosted_room*.py` (~15 dosya) — çok kişili grup oturumları, lead/replica/peer modeli, work-lineage, policy checkpoint.
- **Delegation backends plugin'i:** `plugins/delegation/default` bugünkü routing.

**Rust kapsam hedefi:** `hermes-multiagent` — PLAN §9 (orchestrator + isolated context + dependency graph + conflict resolution). Hermes'te: spawn/batch/routes/worktree var; "task dependency graph" Rust'ta tamamlanmalı. P1.

### 3.11 Gateway — Messaging platformları

Ayrıntı §6'da. Mimari özet: `gateway/run.py` facade + `run_*.py` faz dosyaları (~60), `session*.py` (~100 dosya; kimlik, ingress, busy controls, transcript, handoff…), `stream_consumer*.py`, `hosted_room*.py`, `kanban_watchers*.py`, slash mixins, `authz_mixin.py`, `platforms/base.py` + `platform_registry.py`. İki mesaj guard'ı, token lock'lar, profile-scope kuralları, streaming sözleşmesi (4 invaryant), delivery ledger, restart/liveness gözcüleri.

### 3.12 Scheduler — Cron + event-driven jobs

- **`cron/` (69 modül):** `jobs.py` (store) + `scheduler.py` (tick) + sibling'ler. Zamanlama: süre (`30m`), "every" ifadeleri (`every monday 9am`), 5-alan cron, ISO one-shot. İş alanları: `skills`, `model/provider` override, `script` (pre-run veri toplama; `no_agent=True` tam iş; her zaman `HERMES_HOME/scripts/` altında DOSYA), `context_from` (A'nın çıktısı B'nin prompt'una), `workdir`, `timezone` (IANA; pin tüm yolu sahiplenir), `grace_minutes`, çoklu-platform teslim.
- **Sağlamlaştırma invarıantları:** inactivity watchdog (varsayılan 600 s idle; `HERMES_CRON_TIMEOUT`), catch-up penceresi (period/2, 120 s–2 h), at-most-once (`tick()` `next_run_at`'ı dispatch'ten ÖNCE ilerler; executions ledger `scheduled_instant` ikinci fire'ı bloklar), per-home tick lock, headless tick refuse-not-spawn, çok profilli tek ticker (N thread değil), profil başına paralel havuz, restart-safe dış worker (kendi bootstrap'ı).
- **Kullanım:** agent'tan `cronjob_manage` tool'u; kullanıcıdan `hermes cron list|add|edit|pause|resume|run|remove` veya `/cron`.
- **Cron delivery'leri kendi oturumunda** (rol alternasyonu nedeniyle); kaynak oturuma aynalanabilir.

**Rust kapsam hedefi:** `hermes-scheduler` — job store (SQLite), tick loop, catch-up, timezone pinning, script jobs. P1 (temel) / P2 (multiplex + fleet).

### 3.13 Plugin System — (Hermes'te WASM yok; Rust hedefi)

- **Plugin tipleri:** general (hooks + tools + CLI + locale), memory provider, model provider, context engine, image-gen, video-gen, delegation, **platform adapter**, cron provider, config backend, dashboard auth.
- **Keşif:** `PluginManager` (`hermes_cli/plugins.py`, ~100 sibling dosya); `plugins/<name>`, `~/.hermes/plugins/`, `./.hermes/plugins/`, pip entry points; bundled-first (memory) / later-wins (general) ayrımı.
- **İzolasyon:** `plugins.isolation: host` — her kullanıcı plugin'i profil başına ayrı host process'inde (`plugin_host.py` + `plugin_host_child.py` + `plugin_host_wire.py` çerçeveli JSON protokol); ABC tipleri tel üzerinde yeniden kurulur; host-asla-host-doğurmaz. (Python'da: subprocess izolasyonu; WASM sandbox Rust hedefi — PLAN §12/§18.)
- **Katalog:** `plugin-catalog/` 2.849 YAML, 40-hex SHA pin zorunlu, PR ile insan-merge, `removed.yaml` kill-list, CI her girişi pin'inde klonlayıp `hermes plugins validate` çalıştırır.
- **Sınır lint:** `scripts/boundary_lint.py` — plugin çekirdek import'ları baseline'a sabit; `hermes_cli/data/plugin_api.json` yayın API yüzeyi.
- **Hook'lar:** `pre_tool_call/post_tool_call/pre_llm_call/post_llm_call/on_session_start/on_session_end` + aux hook'lar + `ctx` yüzeyi (`register_tool`, `register_cli_command`, `register_web_search_provider`, `register_tts_provider`, `register_transcription_provider`, `register_image_gen_provider`, `register_delegation_provider`, `register_locale_dir`, …).

**Rust kapsam hedefi:** `hermes-plugins` + `sdk/` — PLAN §12 (Rust native + WASM + remote HTTP/MCP üç plugin tipi, manifest, registry, compat suite). Hermes'te WASM yok; bu Rust tarafında **yeni katman** (native/HTTP/MCP bugünkü karşılıklar + WASM). P2.

### 3.14 API Server — OpenAI-compatible API

- `gateway/platforms/api_server.py` + `api_server_*.py` (~25 dosya): OpenAI uyumlu HTTP yüzeyi (`/v1/chat/completions`), run idempotency, response store/admissions/identity, room dispatch, profile prefix, cron jobs, memory session parking (agent istek başına yeniden kurulur ama MemoryManager check-out/check-in edilir).
- Toolset: `hermes-api-server` (tüm ajan tool'ları; interaktif UI tool'ları yok).
- `hermes serve` = headless backend (desktop'un çocuk süreci); `hermes dashboard` = SPA + `/chat`.

**Rust kapsam hedefi:** `hermes-api` (Axum). P2.

### 3.15 Voice — STT + TTS + streaming

- **TTS:** `speech/synthesis/` — yerel NeutTS (`local.py`, `neutts_synth.py`, speaker/sample'lar), OpenAI-uyumlu (`openai_compatible.py`), provider plugin'leri (`plugins.py`), streaming (`streaming.py`), delivery, text normalize. Built-in sağlayıcı adları `speech/command_provider.py::BUILTIN_TTS_PROVIDERS`; toolset doc'u: Edge TTS (ücretsiz), ElevenLabs, OpenAI, xAI.
- **STT:** `speech/transcription/` — cloud, local, `whisper_cpp.py`, command provider; chunking, streaming, lease, settings. Built-in adlar `settings.py::BUILTIN_STT_PROVIDERS`.
- **Voice mode:** `speech/voice/`, `voice_mode_transcript.py`, `agent/voice_turn_route.py`, `run_voice.py` (gateway); wake word (`speech/wake_word/`, feature dokümanı `wake-word.md`); gateway'de sesli mesaj → transkripsiyon (`run_inbound_transcription.py`), streaming TTS consumer (`streaming_tts_consumer.py`, `base_streaming_tts.py`, `base_auto_tts.py`).
- **Config bölümleri:** `stt`, `tts` (+ `config_defaults_voice.py`).

**Rust kapsam hedefi:** `hermes-voice` — STT (whisper-rs / cloud), TTS (cloud + yerel), streaming, wake word P2+. P2.

### 3.16 ACP — IDE entegrasyonu

- `acp_adapter/` (22 modül): `server.py` (ACP sunucusu — Zed/JetBrains/VS Code gibi editörler), `gateway_server.py` + `gateway_*` (ACP ↔ gateway köprüsü; media, reply, session meta, commands), `session.py`, `modes.py`, `permissions.py`, `edit_approval.py`, `elicitation.py`, `auth.py`, `catalog.py`, `model_catalog.py`, `events.py`, `tools.py`, `content.py`, `provenance.py`, `entry.py`, `__main__.py`.
- Agent tarafı ACP **istemcisi** de var: `agent/acp_client.py`, `copilot_acp_client.py`, `acp_openai_bridge.py` (Hermes başka ACP sunucularına bağlanabilir — codex app server runtime'ı da bu aile).
- Toolset: `hermes-acp` (coding postürü; clarify UI'siz).
- Gateway'de ACP oturum yaşam döngüsü: `session_acp_lifecycle.py`.

**Rust kapsam hedefi:** `hermes-acp`. P2.

### 3.17 Observability — Metrics + tracing

- Hermes'te **yerleşik açık telemetry yok** (opt-in kuralı; root rubric: "outbound telemetry without an opt-in gate" reddedilir). Mevcut: `hermes logs` + log rotasyonu (`hermes_logging.py`), `hermes debug` (share upload'ı — INFO+ log'da kullanıcı içeriği yasağı HX017), `trace_upload.py`, compression/turn telemetri olayları (`context_compressor_telemetry.py`, `compaction_events.py`), `evals/` (canlı model A/B + probe harness'ları), `batch_runner.py` + `trajectory_compressor.py` (eğitim verisi üretimi), kullanıcı-yanı gözlemlenebilirlik: `hermes doctor`, usage/billing view (`usage_gauges.py`, `billing_view.py`), `hermes_cli/observability/`.
- OTel/Langfuse gibi backend'ler **plugin-catalog** girişleri (`hermes_otel.yaml`, `langfuse.yaml`).

**Rust kapsam hedefi:** `hermes-observability` — PLAN: OpenTelemetry + ölçüm laboratuvarı (§13). Hermes'te birebir karşılık yok; Rust'ta v1'de log + metrik temeli, dışa aktarım opt-in. P0-güvenlik komşusu (log redaksiyon invarıantı) / P1.

### 3.18 Learning Loop — Skill creation + improvement (özellikle atlama yok)

- **Autonomous skill yaratımı:** karmaşık görev sonrası agent `skill_manage(create)` ile skill taslağı üretir; `tools/skill_provenance.py` (köken izleri), `skills_tool_dedup.py`.
- **Kullanım sırasında iyileştirme:** skill patch akışı + curator döngüsü (§3.5); `agent/learn_prompt.py` (deneyimden öğrenme prompt kuralları), `learning_graph.py` + `learning_graph_render.py` + `learning_mutations.py` (öğrenme grafiği mutasyonları).
- **Nudge:** oturum içi "kalıcı bilgi" iteleri (`agent/completion_notices/`, `insights.py`).
- **Davranış güvenliği:** skill'lerin otomatik değişimi sınırlı/denetlenebilir (taslak → test → onay → registry; eski sürüm geri alınabilir — PLAN §8 ile birebir).
- README konumlandırması: "the only agent with a built-in learning loop" — farklılaştırıcı #1.

**Rust kapsam hedefi:** `hermes-learning` — P1 (Skills ile birlikte; PLAN §8 akış diyagramının Rust karşılığı).

---

## 4. Tool Envanteri

### 4.1 `_HERMES_CORE_TOOLS` — 41 tool (tüm platform temel setleri bunu miras alır)

Referans: `tools/toolsets.py` L32–57.

| Kategori (PLAN §5 eşleme) | Tool'lar |
| --- | --- |
| Filesystem | `read_file`, `write_file`, `patch` (fuzzy-match), `search_files` (içerik + dosya) |
| Terminal | `terminal` (arka plan + sudo + onay), `process_manage` (list/stdin/kill/handoff) |
| Browser | `browser_exec` (CDP), `browser_cdp` (ham CDP), `browser_dialog`, `browser_vault` (vault login; ertelenmiş) |
| Web | `web_search`, `web_extract` |
| Memory | `memory` (notlar + kullanıcı profili; inline executor) |
| Delegation | `delegate_task` (tek/batch/arka plan/heartbeat) |
| Code | `execute_code` (Python; tools'ları RPC ile çağıran kernel) |
| Multimodal | `vision_analyze`, `image_generate` |
| Skills | `skills_list`, `skill_view`, `skill_manage` |
| Todo | `todo_list` (inline executor) |
| Cron | `cronjob_manage` |
| Kanban (14) | `kanban_show`, `kanban_list`, `kanban_complete`, `kanban_block`, `kanban_request_review`, `kanban_request_changes`, `kanban_heartbeat`, `kanban_comment`, `kanban_create`, `kanban_link`, `kanban_unblock`, `kanban_attach`, `kanban_attach_url`, `kanban_attachments` |
| System | `computer_use` (cua-driver; macOS/Win/Linux arka plan masaüstü kontrolü) |
| Communication (bağlantı) | `manage_connections` (connector hesap durumları + auth linkleri) |
| Session | `session_search`, `text_to_speech`, `clarify` |

### 4.2 Core dışı statik tool'lar (TOOLSETS + GUI toolset'lerinde adı geçen; toplam statik ad = 62)

| Toolset | Tool'lar | Kaynak |
| --- | --- | --- |
| `desktop_ui` (11) | `read_terminal`, `close_terminal`, `desktop_preview`, `drive_preview`, `annotate_preview`, `read_window_below`, `focus_pane`, `react_to_message`, `gui_tour`, `show_tip`, `set_theme` | `tools/read_terminal_tool.py` vb.; yalnızca GUI oturumlarında (`tui_gateway/server.py::_load_enabled_toolsets`) |
| `project` | `desktop_project` | `tools/project_tools.py` |
| `catalog` | `manage_catalog` | `tools/connectors/tool.py` |
| `onboarding` | `setup_beat` | `tools/setup_beat_tool.py` |
| `discord` / `discord_admin` | `discord` (okuma + katılım: mesaj çekme, üye arama, thread açma), `discord_admin` (kanal/rol listeleme, pin, rol atama; `discord.server_actions` config izin listesi) | `tools/discord_tool.py` |
| `video` | `video_analyze` | `tools/vision_tools.py` |
| `video_gen` | `video_generate` + `xai_video_edit`, `xai_video_extend` (plugin) | `tools/video_generation_tool.py`, `plugins/video_gen/xai/` |
| `x_search` | `x_search` (xAI Responses API) | `plugins/web/xai/` (plugin) |

### 4.3 Runtime'da eklenen tool'lar

- **MCP sunucu tool'ları:** `mcp-<server>` toolset'leri, keşifle (`tools/mcp/registration.py`), profil-scope'lu trust gate.
- **Plugin tool'ları:** `ctx.register_tool` (ör. `a2a` toolset — `plugins/platforms/a2a/tools.py`; `spotify` — catalog plugin'i; homeassistant).
- **Tool search köprüsü:** `tool_search`, `describe`, `call` (`tools/tool_search.py`; şema yüzeyi eşik aşılırsa toplanır).
- **Kural:** "yüzey yeteneği SESSION'ın özelliğidir" — GUI tool'ları toolset ile açılır, env değişkeniyle değil.

### 4.4 PLAN §5 kategori eşlemesi notları

- **Git:** ayrı Git tool seti yok (`git status/diff/commit` terminal üzerinden; + `skills/github`); worktree yönetimi CLI'ın alt sistemi (`hermes_cli/worktree_*.py`, ~9 dosya).
- **Data (JSON/CSV/SQL):** ayrı tool yok — `execute_code` üzerinden.
- **Communication (send_message):** **bilinçli yok** — "there is deliberately no agent-callable send_message tool" (`tools/toolsets.py` yorumu). Hermes bu kule basamağını reddediyor; mesaj teslimi platform adapter'ları aracılığıyla.
- **System:** `computer_use` + `process_manage`; ayrı `environment` tool'u yok.

---

## 5. Toolset Envanteri

**`tools/toolsets.py::TOOLSETS` — 49 statik giriş** (+2 retired): temel kategoriler (web, search, x_search, vision, video, image_gen, video_gen, computer_use, terminal, skills, browser, cronjob, file, tts, todo, memory, context_engine, session_search, connections, project, bot_room), GUI toolset'leri (desktop_ui, onboarding[desktop-only], catalog[desktop-only]), etkileşim (clarify, code_execution, delegation, kanban), Discord (discord, discord_admin), senaryo (debugging, safe, coding[posture]), platform kompozitleri: **hermes-cli, hermes-acp, hermes-api-server, hermes-cron, hermes-telegram, hermes-discord, hermes-whatsapp, hermes-slack, hermes-signal, hermes-bluebubbles, hermes-email, hermes-mattermost, hermes-matrix, hermes-sms, hermes-webhook, hermes-gateway** (11 platform kompozitinin birleşimi).

**Ek katmanlar:**
- `RETIRED_CORE_BUNDLES`: `hermes-weixin`, `hermes-qqbot` (çekirdekten çıkan platformlar; kaydedilmiş seçimler çözülmeye devam eder).
- `hermes-<platform>` örtük bundle'ı: çekirdekten çıkmış/kesinleşmiş her plugin platformu için core tools + plugin'in kendi tool'ları (`_plugin_platform_bundle`).
- Plugin toolset'leri: `spotify`, `a2a`, `homeassistant` (+ katalog). `_DEFAULT_OFF_TOOLSETS` = {spotify, discord, discord_admin, video, video_gen, x_search, a2a, kanban}.
- MCP server toolset'leri: `mcp-<server>` + alias sistemi.
- `CLIENT_SURFACE_TOOLSETS` = {project, desktop_ui, catalog} — istemci ekler, config'e yazılmaz.
- Seçim semantiği: `enabled/disabled` listeleri; disabled SON uygulanır; composite bundle adı disable edilirse yalnızca non-core farkı sökülür; platform-gated toolset'ler (`TOOLSET_SESSION_PLATFORMS`) oturum platformuna göre düşer.

---

## 6. Gateway Platformları ve Adapter Mimarisi

### 6.1 Platform listesi

**Çekirdek registry** (`hermes_cli/platforms.py::PLATFORMS`, menü deterministik): `cli, telegram, discord, slack, whatsapp, whatsapp_cloud, signal, bluebubbles, email, mattermost, matrix, webhook, api_server, cron` (14).

**Plugin adapter dizinleri** (`plugins/platforms/`, 21): `a2a, bluebubbles, buzz, discord, email, google_chat, irc, line, matrix, mattermost, ntfy, photon, raft, signal, simplex, slack, sms, teams, telegram, whatsapp, whatsapp_cloud`.

**Plugin-only platformlar** (çekirdek menüde yok): `a2a, buzz, google_chat, irc, line, ntfy, photon, raft, simplex, sms, teams` (11). → Eşsiz toplam ≈ **25 ingress** ("25+ platform" iddiası tutuyor).

Ayrıca: `gateway/relay/` (paylaşılan-ingress fronting katmanı; RFC-ish frame protokolü), `gateway/outbound/` (webhook hedefleri), `msgraph_webhook.py` (Teams/Graph), `webhook_*.py` (coalesce, filters, mcp events, delivery).

### 6.2 Adapter mimarisinin koddan çıkarımı

- **Adapter:** `plugins/platforms/<name>/adapter.py`; platforma özgü altyapı `gateway/platforms/base.py` (`BaseAdapter`: `_pending_messages` kuyruğu, `_canonicalize` kimlik seam'i, `_media_delivery_scope`) + mixin dosyaları (`base_chunking`, `base_delivery_ledger`, `base_exec_approval`, `base_image_sniff`, `base_kanban_media`, `base_media_flags`, `base_post_delivery`, `base_session_command`, `base_streaming_tts`, `base_auto_tts`, `base_log_safety`).
- **Registry:** `gateway/platform_registry.py::platform_registry` (`PlatformEntry`: label, emoji, `trusted_inbound`, `display_tier`, `shared_env_prefixes`, `serves_profile_prefix`, token-lock davranışı). Yeni platform rehberi: `gateway/platforms/ADDING_A_PLATFORM.md`.
- **Kimlik ve routing:** her inbound olay için BİR kez `gateway/session_identity.py::resolve_identity` → frozen `RoutingIdentity` (hangisi aldın / kim kabul edebilir / nerede çalışır). `transport_profile ≠ runtime_profile` normal (paylaşımlı bot → yönlendirilmiş uydu). Kimlik süreç dışına `sessions.transport_profile` sütunuyla taşınır.
- **Çoklu profil (multiplex):** `gateway.multiplex_profiles` (varsayılan on; otomatik çözümleme `gateway_multiplex_mode.py`); token lock'lar (`acquire_scoped_lock`) aynı kimlik bilgisini iki profilin paylaşmasını engeller; scoped-secret okuma tek nokta (`platforms/_shared.get_scoped_secret`).
- **Mesaj guard'ları (2 sıra):** adapter kuyruğu (aktif oturum) + runner guard (`/stop /new /queue /status /approve /deny`).
- **Streaming sözleşmesi:** draft frame'ler prefix-stabil; final tüketicide; interim gönderiler `_interim_send` taşır; düzeltme edit ile.
- **Teslimat:** `delivery.py` + `delivery_ledger.py`, media (`media_fetch/policy/repair`), sticker cache, reaction, thread/branch (`slash_commands_branch_thread`), completion notes.
- **Gateway yaşam döngüsü:** kontrol socket'i (`control_socket.py`), restart watcher/loop guard, systemd scope/notify, scale-to-zero (`scale_to_zero.py`), idle exit, "gateway, desktop'tan bağımsız yaşar" politikası (detach spawn).

**Rust kapsamı:** PLAN §11 ilk aşama Telegram, Discord, Slack, WhatsApp, Matrix, Webhook, REST API, WebSocket — Hermes karşılıkları mevcut adapter'ların birebir karşılıkları. P2 (v1 öncesi CLI/TUI ile başla).

---

## 7. Provider Envanteri

### 7.1 Model sağlayıcıları — 38 ProviderProfile (`plugins/model-providers/`)

`actual, ai-gateway, alibaba-coding-plan, alibaba, anthropic, arcee, azure-foundry, bedrock, commandcode, custom, deepinfra, deepseek, fireworks, gmi, google, huggingface, kilocode, kimi-coding, lmstudio, meta-ai, minimax, nebius-token-factory, nous, novita, nvidia, ollama-cloud, openai-codex, opencode-zen, openrouter, qwen-oauth, router, stepfun, tencent-tokenhub, upstage, vertex, xai, xiaomi, zai`

- Her profil: `providers/base.py::ProviderProfile` (auth_type, base_url, env_var, api_mode, reasoning desteği, PKCE/OAuth `start_pkce_login`, `fetch_models`, `prepare_messages`, `build_extra_body`, `build_api_kwargs_extras`, `supported_reasoning_efforts`).
- Transport'lar: `chat_completions`, `codex_responses` (+ Codex App Server runtime: `codex_app_server.py` + session/event projector), `anthropic` native, `bedrock`. `api_mode` config'de taşınır; URL algılaması `runtime_provider.py`.
- **Fallback + credential pool + auth çeşitliliği:** `hermes auth` komut ailesi (`auth_*.py` ~20 dosya: device flow, PKCE plugin, OAuth grants, minimax/qwen/zai/kimi/xai/openrouter/nous akışları), anon/Nous free-tier sign-in (`anon_auth.py`), OAuth token yaşam döngüsü.
- Aux route'lar (`auxiliary:` config bölümü) her görev için ayrı provider/model sabitleyebilir.

### 7.2 Tool-sağlayıcı registry'leri (hepsi plugin-kaydırmalı `ProviderRegistry`)

| Registry | Sağlayıcılar | Referans |
| --- | --- | --- |
| Web search/extract | `firecrawl, parallel, tavily, perplexity, exa, searxng, brave-free, ddgs, keenable, openai_native, xai` + keyless ring (`exa, parallel, firecrawl, keenable`) + Nous portal | `agent/web_search_registry.py`, `plugins/web/` (12 dizin) |
| Image gen | `fal` (legacy default) + plugin'ler (`plugins/image_gen/`) + Nous Tool Gateway | `agent/image_gen_registry.py` |
| Video gen | plugin'ler (`plugins/video_gen/`, xai dahil) | `agent/video_gen_registry.py` |
| TTS | built-in (Edge TTS, ElevenLabs, OpenAI, xAI, NeutTS-local) + command provider + plugin'ler | `speech/synthesis/providers.py`, `speech/command_provider.py` |
| STT | built-in (cloud, local, whisper.cpp, command) + plugin'ler | `speech/transcription/settings.py` |
| Browser cloud | Browser Use/Browserbase benzeri cloud + local fallback | `browser/session_cloud.py`, `agent/browser_provider.py` |
| Transcription/image/video registry'leri her biri `agent/*_registry.py` + ABC (`agent/*_provider.py`) |

**Not:** PLAN §4'ün provider tablosu (P0: OpenAI, Anthropic, Google, OpenRouter, Ollama, OpenAI-compatible) Hermes'in 38 profilinin bir alt kümesidir; Rust v1 hedefi PLAN'la uyumlu.

---

## 8. Skills / Cron / ACP / Voice / Desktop / Web / TUI envanteri

### 8.1 Skills
- Paketli 44 + opsiyonel 141 SKILL.md (§3.5); hub kaynakları: official, github, clawhub, skillssh (+ search/models); kurulum `hermes skills install …`; curator yaşam döngüsü; agentskills.io uyumu; language-pack'li skill dokümanları; `skill_bundles` (paket kurulum).

### 8.2 Cron
- 69 modül (§3.12); `cronjob_manage` tool'u; `hermes cron` CLI; `/cron` slash; gateway entegrasyonu (`cron_fire.py`, `session_cron*.py`); cron job'ların skill attach desteği; dashboard cron sayfası (`web_server_cron.py`).

### 8.3 ACP
- 22 modül sunucu + agent-tarafı istemciler (§3.16); `hermes-acp` toolset; editör modları, permission istemleri, edit onayı, elicitation form'ları.

### 8.4 Voice
- STT/TTS registry'leri + whisper.cpp + NeutTS + wake-word + voice-mode transcript + gateway ses akışları (§3.15).

### 8.5 Desktop (`apps/desktop/`, Electron + React ~4.5k TS dosyası)
- Kendi native sohbet yüzeyi (TUI gömmez); üç taraf sözleşmesi: Electron (makine/yaşam döngüsü, tipli capability köprüsü), renderer (deneyim), agent backend (gateway/RPC). Gateway-event akışı, server→client istekleri (approval/clarify/sudo/secret), slash paleti, Bot Mode, Projects (workspace'ler), preview pane, deliverable mode, free-tier durum çekme modeli, soft/hard re-home kuralları, misafir içerik güvenlik invarıantı (`setWindowOpenHandler` denies all; trusted-click köprüsü).

### 8.6 Web dashboard (`web/` + `hermes_cli/web_routers/`, ~40 `web_server_*.py`)
- `hermes dashboard` → `/chat`: **gerçek `hermes --tui`'yi PTY üzerinden gömer** (`pty_bridge.py`, xterm.js + WebGL + addon-fit + unicode11). REST/WS aynı oturum token'ı. Router'lar dosya-başına-yüzey. `hermes serve` headless (SPA'yı kapatan `HERMES_SERVE_HEADLESS=1`).
- Yüzeyler: chat, sessions, cron, memory, messaging, gateway, profiles, mcp, files (upload limit/ticket), oauth, plugin profiles, host terminal (SSH dahil), remote media.

### 8.7 TUI (`ui-tui/` Ink + `tui_gateway/` Python)
- `hermes --tui`; Node (Ink) ↔ profilin gateway sahibi üzerinde newline-JSON-RPC WebSocket; **tel Python'da bildirilir, TS'e üretilir** (`tui_gateway/contracts/` Pydantic → openapi/openrpc → `gateway-contract.generated.ts`; stale kontrakt testi kırılır). Yüzeyler: streaming chat, tool activity, approval/clarify/sudo/secret server-istekleri, session picker, slash (yerel + `slash.exec` → `_SlashWorker` subprocess), completions (`complete.slash/path`), tema/skin, connection işlemleri, subagent snapshot RPC'leri (`subagent.list/tail/steer/interrupt` — konuşmayı takip eden okuma-yazın roster), hosted room RPC, i18n katalog, vault, onboarding kartları.

### 8.8 CLI yüzeyi (`cli.py` + `hermes_cli/`, 940 dosya)
- Komutlar (README + dosya adlarından): `hermes` (REPL/TUI), `model`, `tools`, `config set/get/unset`, `gateway` (setup/start/attach/migrate/install/multiplex…), `setup [--portal]`, `update` (işlemsel 6 aşamalı pipeline; fleet restart; snapshot; Windows ZIP fallback), `doctor`, `memory`, `skills` (+install), `plugins` (list/install/update/validate/catalog/isolation…), `cron`, `kanban` (30+ fiil), `curator`, `sessions`, `dashboard`, `serve`, `mcp(-serve)`, `browser`, `send`, `profile`, `auth`, `backup`, `worktree`, `verify`, `debug`, `logs`, `status`, `moa`, `goals`, `loops`, `hooks`, `pets`, `skin`, `vault`, `send`, `export`, `zap/temizlik` vb.
- Slash komut registry'si: `hermes_cli/commands.py::COMMAND_REGISTRY` (tek kaynak; kategoriler Session | Configuration | Tools & Skills | Info | Exit; alias'lar; `cli_only`/`gateway_only`/`gateway_config_gate`).
- Config sistemi: `DEFAULT_CONFIG` + versioned migration; `.env` yalnızca sır; tek yazma seam'i (`atomic_config_write`); üç loader (CLI / genel / effective); kurulum sihirbazı; skin engine (4 built-in skin; saf veri); i18n (17 dil + katmanlı çözümleme).

### 8.9 Diğer yüzeyler (parity özeti)
- **Profile multiplex:** tek gateway N profil; scope kuralları; `profile create/clone (--clone-channels)`, tombstone, serving seti.
- **Credential vault:** OS keychain backend + vault prompt kartları.
- **Update pipeline:** transactional, fleet-scope, freezing compat surface.
- **Batch/trajectory:** `batch_runner.py`, `trajectory_compressor.py`, `toolset_distributions.py` (16 dağıtım), `evals/` — veri üretimi/ARAŞTIRMA tarafı; Rust v1 kapsamı dışı (P2/sonradan).
- **MoA, side-question, oneshot, planning (`plan_prompt.py`, `plan_limits.py`, `plan_snapshot_sync.py`).**
- **Bot Mode / bot chain (`bot_chain.py`, `session_bot*.py`), pets (`agent/pet/`, feature), heartbeat, goals, loops (otonom döngüler), deliverable mode.**
- **Security paketleri:** `approval/` (gate, threat patterns, write approval, smart, YOLO mode), `session_rules/`, redaksiyon ailesi (`agent/redact*.py` ~20 dosya: DB URL, headers, credential stores, phone policy, vault değerleri, Zhipu, spaced config…), `security-guidance` plugin'i, audit.

---

## 9. Parity Matrisi (PLAN §20 ile hizalı)

Öncelikler PLAN §20'den alınmıştır; "v1" = PLAN Phase 1–2 (çalışabilir çekirdek + tam runtime), "sonradan" = Phase 3+.

| # | Özellik | Hermes referansı (kod) | Öncelik | v1'de olmalı mı? |
| --- | --- | --- | --- | --- |
| 1 | Turn döngüsü + fazlar + interrupt + budget | `agent/conversation_loop.py`, `turn_*.py` | **P0** | ✅ v1 |
| 2 | Streaming (token + tool-call parse) | `stream_delivery.py`, gateway `stream_consumer*.py` | **P0** | ✅ v1 |
| 3 | Prompt caching invaryantı (bayt-stabil sistem promptu) | `agent/prompt_caching*.py`, root AGENTS.md | **P0** | ✅ v1 (tasarımdan itibaren) |
| 4 | Session persistence + checkpoint + recovery | `persistence/`, `session_persistence.py`, `checkpoints/` | **P0** | ✅ v1 (SQLite) |
| 5 | Güvenlik temeli: approval gate, redaksiyon, secret scope | `approval/`, `agent/redact*.py`, `secret_scope.py` | **P0** | ✅ v1 |
| 6 | ProviderProfile + 6 P0 provider (OpenAI/Anthropic/Google/OpenRouter/Ollama/compatible) | `providers/base.py`, `plugins/model-providers/*` | **P0** | ✅ v1 |
| 7 | Transport: chat_completions (+ streaming) | `agent/transports/chat_completions.py` | **P0** | ✅ v1 |
| 8 | Fallback + retry + rate guard | `fallback_cooldown.py`, `error_classifier.py` | **P0** | ✅ v1 (temel) |
| 9 | Tool registry + dispatch + check_fn + limits | `tools/registry.py` | **P0** | ✅ v1 |
| 10 | Filesystem + terminal tool'ları (core 6) | `tools/file_tools.py`, `tools/terminal_tool.py` | **P0** | ✅ v1 |
| 11 | Toolset seçim motoru (enabled/disabled, platform resolver) | `tools/toolsets.py` | **P0** | ✅ v1 |
| 12 | Compression (iki katman + tek cache-break) | `context_compressor*.py`, `conversation_compression*.py` | **P1** | ✅ v1 sonu (Phase 2) |
| 13 | Memory: provider ABC + memory tool + session search (FTS5) | `memory_provider.py`, `memory_manager.py`, `session_search_tool.py` | **P1** | ✅ Phase 2 |
| 14 | Context engine plugin ABC + pin/references | `context_engine.py`, `context_pin.py` | **P1** | ✅ Phase 2 |
| 15 | Skills (yükleme + registry + manage tool'ları + agentskills.io) | `skills/`, `tools/skills_tool.py` | **P1** | ✅ Phase 2 |
| 16 | Learning loop (curator + autogen + provenance) | `agent/curator.py`, `learning_graph.py` | **P1** | ✅ Phase 3 (PLAN §15) |
| 17 | Browser (CDP + local Chromium + reaper) | `browser/`, `tools/browser_*.py` | **P1** | ✅ Phase 2 |
| 18 | Terminal backend'leri local/Docker/SSH | `terminal_backends/{local,docker,ssh}.py` | **P1** | ✅ Phase 2 (Modal/Daytona/Vercel: P2) |
| 19 | MCP client (+ trust model, OAuth) | `tools/mcp/` | **P1** | ✅ Phase 2 |
| 20 | MCP server (Hermes tools dışa açık) | `agent/transports/hermes_tools_mcp_server.py` | **P1** | ✅ Phase 2 |
| 21 | Subagent delegation (spawn/batch/background/routes) | `agent/subagents/` | **P1** | ✅ Phase 2–3 |
| 22 | Vision + image gen + TTS/STT tool'ları | `tools/vision_tools.py`, `image_generation_tool.py`, `tts_tool.py` | **P1** | ✅ Phase 2 |
| 23 | Cron scheduler (temel: job store + tick + catch-up + timezone) | `cron/jobs.py`, `cron/scheduler.py` | **P1** | ✅ Phase 3 (PLAN §15; Hermes'te çok derin — temel özellik P1) |
| 24 | Provider routing engine (latency/cost/health) | Hermes'te kısmi (aux routes, smart_model_routing); PLAN §4 tam | **P1** | ✅ Phase 2 (Rust'ta genişletilecek) |
| 25 | Credential pool + vault | `agent/credential_pool*.py`, `agent/vault_*.py` | **P1** | ✅ Phase 2–3 |
| 26 | Gateway çekirdeği + 5–8 platform adapter (Telegram/Discord/Slack/WhatsApp/Matrix/Webhook/API) | `gateway/`, `plugins/platforms/*` | **P2** | ⏳ Phase 3 |
| 27 | Multiplex profiles + token locks + scoped secrets | `gateway/AGENTS.md § Profile scope` | **P2** | ⏳ v1 sonrası (tek profil v1'de yeter; tasarım hazırlanmalı) |
| 28 | Kanban + dispatcher + hosted rooms | `hermes_cli/kanban_db*.py`, `gateway/hosted_room*.py` | **P2** | ⏳ Phase 3+ |
| 29 | OpenAI-compatible API server | `gateway/platforms/api_server*.py` | **P2** | ⏳ Phase 3 |
| 30 | Plugin SDK (Rust/WASM/remote) + catalog | `plugins/`, `plugin-catalog/` (2.849) | **P2** | ⏳ Phase 3 (WASM yeni) |
| 31 | Plugin host izolasyonu | `hermes_cli/plugin_host*.py` | **P2** | ⏳ Phase 3 (Rust: WASM+OS sandbox) |
| 32 | Voice mode + wake word + streaming TTS | `speech/` | **P2** | ⏳ Phase 3+ |
| 33 | ACP editör entegrasyonu | `acp_adapter/` | **P2** | ⏳ Phase 3 |
| 34 | TUI (Ink karşılığı) + JSON-RPC contract üretimi | `ui-tui/`, `tui_gateway/contracts/` | **P2** | ⏳ Phase 3 (CLI önce) |
| 35 | Web dashboard (PTY-embedded TUI) | `web/`, `hermes_cli/pty_bridge.py` | **P2** | ⏳ sonradan |
| 36 | Electron desktop | `apps/desktop/` | **P2** | ⏳ sonradan |
| 37 | x_search, video_gen, computer_use, connections (service-gated) | `plugins/web/xai/`, `plugins/video_gen/`, `tools/computer_use_tool.py` | **P2** | ⏳ sonradan (check_fn ile kapılı) |
| 38 | MoA, side-question, oneshot, scripted prelude | `agent/moa_*.py`, `side_question.py`, `oneshot.py` | **P2** | ⏳ sonradan |
| 39 | Skills hub + plugin catalog keşfi | `tools/skills_hub*.py`, `plugin-catalog/` | **P2** | ⏳ Phase 3+ |
| 40 | i18n (17 dil) + skins + language packs | `agent/i18n*.py`, `hermes_cli/skin_engine.py` | **P2** | ⏳ sonradan |
| 41 | Update pipeline + PM + service installer (systemd/launchd/Windows) | `hermes_cli/update_cmd*.py`, `gateway.py` | **P2** | ⏳ sonradan (Rust'ta farklı strateji) |
| 42 | Batch/trajectory/evals (veri üretimi) | `batch_runner.py`, `trajectory_compressor.py`, `evals/` | **P2** | ⏳ sonradan |
| 43 | Nous Portal/free-tier OAuth + subscription proxy | `hermes_cli/anon_auth.py`, `agent/nous_*.py` | **P2** | ⏳ opsiyonel servis (karar gerekli) |
| 44 | Observability: OTel + metrik + audit | bugün yalnızca log/telemetri olayları + catalog plugin'leri | **P1** (PLAN §21.4: ilk sürümün parçası) | ✅ v1'de temel (log + redaksiyon + metrik iskeleti) |

**Matrisden P0 kararları (özet):** v1'in omurgası = turn döngüsü + streaming + prompt-cache invaryantı + SQLite persistence/recovery + güvenlik temeli (approval/redaksiyon/scope) + ProviderProfile deseni (6 provider) + tool registry/dispatch + toolset motoru + filesystem/terminal tool'ları. Bu 11 madde PLAN §20'nin P0 satırlarıyla birebir örtüşür ve Hermes'te karşılığı olan davranışlarla eşlenmiştir.

---

## 10. Açık Sorular / Riskler

1. **"70+ tool" iddiası ile kod arasındaki fark:** statik kayıt 59 (core 41 + GUI/kategori 21'den 18 bağımsız), TOOLSETS'te adı geçen 62, köprüyle ~65. 70+, MCP/plugin runtime'larını varsayıyor. Tool-engine ajanı Rust'ta sayı hedefini "**statik çekirdek 60+ + runtime eklentiler**" olarak tasarlamalı; testlerde sayaç-asert yok (proje kuralı: davranış sözleşmeleri, change-detector değil).
2. **Toolset sayısı (~28 vs 49):** `TOOLSETS` 49 statik; konfigüratörde 25. Ajan #5 (tool engine) için toolset modeli: statik dict + plugin/MCP overlay + retired-bundle çözümleme davranışı korunmalı mı? (Kaydedilmiş seçimlerin çözümlenmeye devam etmesi bir uyumluluk sözleşmesidir.)
3. **Send_message yokluğu bilinçli bir tasarım kararı** ("no agent-callable send_message tool"). Rust tarafında PLAN §5 "Communication" kategorisi buna rağmen mi tasarlanacak, yoksa Hermes'in footprint-ladder ilkesi mi alınacak? Açık mimari kararı gerektirir.
4. **Multiplex/profile-scope karmaşıklığı:** gateway'in profile-scope, secret-scope, token-lock davranışları Hermes'in en zor kısmı. v1 tek profille başlayacaksa bile **fail-closed secret scope desenini ilk günden** almak riskleri azaltır (agent #8/güvenlik ile koordine).
5. **Prom caching invaryantı Rust tasarımını şekillendirmeli:** Rust'ta "immutable Arc konfigürasyon" hedefiyle uyumlu; ama compression tek cache-break olarak modellenmeli, toolset değişimi oturum ortasında yasak. Ajan #2/#4 ile ortak ADR.
6. **ACP çift yönlü:** Hermes hem ACP sunucusu hem istemcisi. Rust v1'de hangisi? (Sunucu — editör entegrasyonu — öncelikli görünür.)
7. **Voice sağlayıcı ciro:** Edge TTS (ücretsiz), NeutTS (yerel), ElevenLabs/OpenAI/xAI, whisper.cpp — Rust'ta karşılıklar; wake-word (porcupine benzeri) lisans/kütüphane seçimi açık.
8. **plugin-catalog 2.849 giriş:** Rust'ta katalog uyumluluğu (YAML manifest + SHA pin) korunursa topluluk geçişi kolaylaşır; Python plugin ABI'si Rust'ta taşınamaz — SDK tasarımı ajan #10'un sorusu.
9. **Lisans/marka:** AGENTS.md'de MIT; PLAN §21.1 onay bekliyor. Envanter bu karara bağımlı değil ama v1 README'si "independent reimplementation" beyanı taşımalı.
10. **`kanban_schedule` belirsizliği:** `tools/AGENTS.md` kanban tool listesinde `kanban_schedule` sayarken `_HERMES_CORE_TOOLS`'ta yok. Tool-engine ajanı kanban tool setinin gerçek üyeliklerini `tools/kanban_tools.py`'dan teyit etmeli (kodda loop ile kayıt; tek doğruluk kaynağı orası).
11. **Web search keyless ring:** anonim ücretsiz katman (round-robin) etik davranış; Rust'ta varsayılan açık mı kapalı mı? (`web.keyless_fallback: false` ile kapatılır) — açık soru.
12. **Windows desteği:** Hermes native Windows'ı destekliyor (proactor accept, shim-teardown hikayesi). Rust crate seçimlerinde (PTY, cgroup-teşhisi, FS izinleri) cross-platform davranış ParityTest'lerle sabitlenmeli.

---

**Sonraki adım (ajan #1 için kapanış):** Bu envanter, diğer ajanların modül tasarım belgelerinin girdisi. Sayısal uyuşmazlıklar §10'da açık bırakıldı; her ajan kendi modülüne ait satırları bu dokümandaki dosya referanslarından doğrulayıp kendi parity hedefini yazmalıdır.

# Meridian Constitution

> Canonical Sync Mirror of [`docs/specs/CONSTITUTION.md`](../../docs/specs/CONSTITUTION.md) (Constitutional Lock v2.1.0 — Phase 0 Final Architecture Amendment). Both documents MUST remain 100% synchronized on every red line, visual charter rule, scope boundary, and governance rule.

## Core Principles

### I. Clean-Room Native Fusion & Zero Legacy Glue (Red Line 1)

- Whole-directory copies from `video-workbench`, `agy-hub`, or `agy-lens` MUST NOT occur anywhere in Meridian.
- Cross-module or cross-repo symlinks, directory junctions, NTFS reparse points, and `file:` local dependency links pointing outside Meridian MUST NOT exist in `crates/`, `apps/`, `workers/`, or `docs/`.
- `/vw-api/*` HTTP shims, DSH Cordis host glue (`@deepseek-ai/dsh-*`, `@deepseek-ai/cordis`, `dsh-core-runtime`, `dsh-shell`, `cordis.patch.yml`, `adapter/dsh.ts`), `@deepseek-ai/*` package dependencies, and cross-stack glue layers MUST NOT be introduced anywhere in the workspace (`Cargo.toml`, `package.json`, lockfiles, or source code).
  - Track B (`crates/os-runtime`) support for `dsh` (`CliBackend::Dsh`) MUST remain strictly an isolated subprocess stdio protocol adapter for a user-installed external CLI executable and MUST NEVER introduce `@deepseek-ai/*` npm dependencies or Cordis runtime coupling.
- `apps/web` MUST NOT depend on or import `remotion` or `@remotion/*` packages. Remotion bundling and export rendering MUST remain strictly isolated in the on-demand one-shot child process `workers/video-node/src/remotion-runner.ts` over stdio NDJSON (`RENDER_PROTOCOL_VERSION = 1`), with zero persistent local control port.
- Local reverse proxies MUST NOT be used; Track A / `Adaptive` in-process connections MUST connect directly via official upstream protocols and Track B MUST invoke official CLIs under isolated `HOME` or isolated API-key environments.

### II. Contract-First IPC & Unidirectional Crate DAG (Red Line 4)

- **`docs/specs/IPC_CONTRACT.md` as Sole IPC Authority (Three-Way Parity)**: All frontend-to-backend capabilities MUST strictly conform to the Rust DTOs, all registered Tauri Commands declared in `docs/specs/IPC_CONTRACT.md` (53 baseline commands + 16 Phase 2/R1/R3/org/ComboHub commands = **69 commands** including `switch_track`, `switch_thread_combo_hub`, `probe_pool_endpoint`, `delete_pool_endpoint`, `list_recent_media_jobs`, dynamic `departments`/`employees` CRUD, and N:M `combo_hubs` CRUD), **4** `os://*` event channels (`os://attention-updated`, `os://telemetry-updated`, `os://runtime-event`, `os://runtime-lagged`), and **5** SQLite migrations (`0001`–`0005`) (`apps/desktop/src-tauri/src/{lib.rs,commands.rs}` & `crates/os-app/src/dto.rs` ↔ `apps/web/src/lib/bridge/`).
- UI components, contexts, overlays, action helpers, and studio ports (`apps/web/src/{app,shell,stages,studios}`, `lib/thread-actions.ts`, `studios/*/ports/*`) MUST NOT access `window.__TAURI_INTERNALS__` or call `invokeKernel` directly outside `apps/web/src/lib/bridge/`. `fork_thread`, `studio_call_tool`, `switch_track`, `switch_thread_combo_hub`, `probe_pool_endpoint`, `delete_pool_endpoint`, `departments`/`employees`/`combo_hubs` CRUD, and `convertFileSrc` MUST be wrapped exclusively inside `apps/web/src/lib/bridge/`, and undocumented IPC commands or out-of-band HTTP/WebSocket backdoors MUST NOT exist.
- **Three-Way Parity Mandate**: `docs/specs/IPC_CONTRACT.md`, Tauri/DTO bindings, and `apps/web/src/lib/bridge/` MUST stay 100% synchronized across all registered command signatures, payload/return structs (including `browser_capture_to_thread -> BrowserCaptureResult`), and migration indices.
- **Isomorphic Web Preview**: Web preview mode without the Rust kernel MUST share the isomorphic in-memory adapter in `apps/web/src/lib/bridge/` and MUST NOT hardcode fake business payloads, empty "discovery market" placeholders, or fabricated success receipts inside UI components; runtime UI modules MUST NOT directly import `preview-data` or `workspace-fixtures`.
- **Strict Unidirectional Cross-Crate DAG (`crates/os-*` MUST NOT reverse-depend on `studio-*`)**:
  - OS kernel crates (`crates/os-core`, `crates/os-db`, `crates/os-pool`, `crates/os-telemetry`, `crates/os-governance`, `crates/os-scheduler`, `crates/os-studio-sdk`, `crates/os-runtime`) MUST NEVER depend on any `crates/studio-*` crate (`studio-code`, `studio-video`, `studio-video-drivers`, `studio-video-bridge`) in either `[dependencies]` or `[dev-dependencies]`. Cross-studio coordination MUST pass solely through `os-studio-sdk` traits (`StudioPlugin` / `StudioRegistry`).
  - `crates/os-app` (`MeridianApp`) is strictly bounded as the host-agnostic Application Composition Root / Facade above `os-*` kernel crates and `studio-*` plugins; NO OS kernel crate may depend on `os-app` or `studio-*`.
  - Media & Voice Bridge DAG: `crates/studio-video-bridge` MAY depend unidirectionally on `os-pool`, `os-telemetry`, `os-core`, `os-studio-sdk`, `studio-video`, and `studio-video-drivers`, and MUST NEVER depend on `os-app` or `os-runtime`.

### III. Zero Hidden Metadata in User Workspaces (Red Line 3)

- Meridian MUST keep every user code repository and video project directory 100% pure and MUST NEVER write `.meridian/`, `.vw/`, hidden state directories, temporary config databases, trash ledgers, Git worktree checkouts, CLI isolated `HOME` directories, or render staging artifacts inside any user workspace.
- All runtime state (`meridian.db`, `CredentialVault`, `cli-homes/`, `worktrees/`, `ManagedTrashStore`, AssetHub storage, and render staging) MUST reside strictly under host-controlled `data_dir` or OS temp directories.
- Path guards (`os_core::path_guard`, `studio_code::path_guard`, `studio_video::path_guard` / `ManagedTrashStore`, and `workers/video-node/src/path-guard.ts`) MUST reject `.meridian` / `.vw` path segments, `..` traversal, UNC paths, NUL bytes, and symlink/junction escapes. `data_dir` and all registered workspace roots MUST be **mutually non-containing** (`apps/desktop/src-tauri/src/state.rs`, `crates/os-app/src/{lib.rs,catalog/workspace.rs}`), and `state.rs` MUST NEVER silently fall back to writing `.meridian-data` inside a user workspace CWD when `app_data_dir` is absent.

### IV. Equal 3-Column Organizational Model & Six Non-Overlapping Scope Boundaries (Frozen)

- **Destructive Removal of Legacy 8-Space & Privileged `ceo` Window**:
  - Meridian MUST NOT preserve any privileged global `ceo` executive space, standalone finance/account-matrix window, or flat 8-space sidebar (`ceo` space and `CeoInboxStage`, `ApprovalQueueSection`, `CeoRunningTasksList`, `AccountMatrixPane`, `DepartmentReportPane` MUST be destructively removed from the frontend).
  - The authoritative product model is **Dynamic `Departments -> Employees (Bots)` × `Playbook & Model Combination Hub` × `Dynamic Human-Ergonomic Viewports` (`code` | `video`)** with a **vertical plugin column** at the top of the Left Rail and a **floating `agy-lens` micro-capsule** anchored at the top-right edge of the TitleBar. All runtime approvals, `ask_user` prompts, `ambiguous` fail-closed alerts, and `InlineBrowserCard` handoffs render **inline inside the triggering employee's conversation/viewport**, while backend `os-governance` safety gates and `attention_queue` remain intact without degradation.
- **Project as Container, Not Tab**: A workspace directory is the single physical source of truth for one production or one repository.
- **Canvas vs Director Separation**: Canvas manages spatial relationships (Figma spacious density) while Director manages timeline and final cut (Resolve compact density); they share the workspace and undo stack but MUST NOT share selection semantics or Group models.
- **Global Shell Fixed Skeleton + `WorkspaceViewRegistry` Bidirectional Slot Protocol (Left/Right Adaptive Slots Allowed Absent)**:
  - ONLY the top-left vertical plugin column (`部门/员工切换`, `全局资产库`, `做法与模型组合 Hub`, `引擎接入`, `偏好设置`, plus extensible plugin slots) and minimal bottom status slot belong to the fixed global left shell, separated by a hairline divider.
  - Every dynamic main viewport (`code`, `video`, and future playbook viewports) registers three slots with the shell via **`WorkspaceViewRegistry` / `WorkspaceViewRegistration`**:
    - `leftSlot?: ReactNode` (`code`: Worktree/thread/department tree; `video`: video project files/library/groups; or `null`/unregistered for minimalist views — **allowed completely absent with zero empty gutter**; users can always switch employees/departments via the fixed top-left `部门/员工切换` plugin even when `leftSlot` is `null`);
    - `centerStage: ReactNode` (adaptive main perspective + bottom-center `Composer` quick-switch bar);
    - `rightSlot?: ReactNode` (`code`: project file tree + live file preview + Git Diff/merge checks; `video`: video editor/properties + `VoiceStudioEditor` real TTS synthesis + media generation + export + on-demand asset picker; or `null`/unregistered — **allowed completely absent with zero placeholder**).
- **Dual TitleBar Floating Popovers (`Overview` Context Popover + `agy-lens` Telemetry Capsule — NEVER a Fixed Sidebar)**:
  - When active subagents or attached workspace artifacts exist (`Review +/-`, `Files`, `Terminal`, `Subagents`, `Background Tasks`, `Artifacts`), the TitleBar renders a compact `Overview` trigger pill (**allowed absent when empty**) that opens a downward floating popover card without consuming static page columns.
  - `agy-lens` MUST live strictly as a compact floating optical capsule in the TitleBar top-right expanding downward into the 4-tab telemetry & cleanup popover (`实时 | 概览 | 额度 | 历史与清理`, dot matrices, `cy-drill`, Segment #4 cleanup), and MUST NEVER become a fixed right sidebar.
- **Bottom-Center Composer Quick Switch & 5-Layer Orthogonal Configuration Charter**:
  - **Layer 1 (Model-First, Protocol-Compatible `resolve_route`)**: `pool_endpoints` caches probed `supported_models`, `protocol`, and `preferred_track`; `resolve_route` resolves strictly across enabled protocol-compatible pools (`explicit compatible pool_id -> cross-pool model match -> first protocol-compatible enabled pool`) and MUST NEVER fall back to hardcoded `'pool_api_sticky'` or 5 static models.
  - **Layer 2 (N:M `sop_methods` ↔ `combo_hubs` Late Binding via `method_combo_bindings`)**: Any fixed `sop_method` can freely mount any compatible `ComboHub`; hub rules (`exclusive_group`, `priority`, `auto_substitute`, `preferred_patterns`) late-bind against live `AvailableModelPool` and surface `↪ 替补` metadata on auto-substitution.
  - **Layer 3 (`Thread > Employee > Method > Global` Per-Field Cascade & `missing_combo_hub`)**: Resolve `combo_hub_source`, `usage_priority_source`, and `pinned_account_source` independently per field with graceful `missing_combo_hub` fallback; bottom `Composer` quick switches (`[ + ]`, `[ 组合配置 Hub ▾ ]`, `[ 主控引擎 · 模型 ▾ ]`, `[ 强度 / 模式 ▾ ]`) apply as Thread-level hot-overrides unless explicitly saved as Employee default.
  - **Layer 4 (Unidirectional Read-Only Dominance, `param_priority`, `clamp_effort`, `execution_baseline`)**: Enforce unidirectional Read-Only Dominance with `param_priority` (`'panel' | 'role' | 'call'`), `lock_model`, `EFFORT_LADDER` / `clamp_effort` convergence across engine switches, and orthogonal `execution_baseline` (`'lean' | 'risk_tested' | 'custom'`).
  - **Layer 5 (`UsagePriority` × `QuotaGuard` Auto-Restore)**: Toggle `'matrix'` vs pinned primary engine without mutating ComboHub rules; `QuotaGuard` tracks 5h/weekly/RPM cooldowns and auto-restores at `resets_at` while strictly preserving zero cross-account retry after write side effects and inline `ambiguous` fail-closed locks.

### V. Phase 3A Redesign Scope & Protected Physical Motion Spec (Red Line 2)

- **Phase 3A Static Visual & IA Redesign Authorization (R2 v2.1.0)**: Rigid static locks on visual hierarchy, card surface depth, typography breathing room, linear SVG icon polish, information density, component aesthetics, and the reorganized 3-column Harness + Dynamic Employee architecture are **lifted** so Phase 3A (`refactoring-ui` commit #1 -> `impeccable` commit #2) can execute a full industrial-grade redesign benchmarked against **Claude Code Desktop, Figma, DaVinci Resolve, and Grok Bot**, while strictly preserving D65 darkroom single dark polarity, zero stray hexes, zero implicit workspace metadata, zero symlinks, and the scope boundaries above. `docs/specs/IA_AND_UI_DESIGN.md` and `docs/specs/FEEL_SPEC.md` MUST stay converged with this architecture.
- **Phase 3B Protected Physical Motion & Interaction Feel (`docs/specs/FEEL_SPEC.md`)**: Core motion curves, interruption physics, and interaction ergonomics MUST remain protected and MUST NOT be degraded without completing the Governance Amendment Procedure:
  - Curves & timing: `cubic-bezier(0.16, 1, 0.3, 1)` (`130ms / 150ms / 220ms`), telemetry/floating `agy-lens` `cubic-bezier(0.22, 1, 0.36, 1)` (`150ms` hover, `220–280ms` bloom), worked-blocks `240ms`, strict GPU-only layout transition ban (`all|width|height|left|top|grid-template-*`), `scrollbar-gutter: stable`, and `@media (prefers-reduced-motion: reduce)` degradation.
  - Shell & Video Studio interaction physics: `>= 65%` main stage width at `1440px`, `Shift+\` focus mode preserving prior sidebar states & strict 5-tier `Esc` unwind stack, interruptible rAF zoom/pan/snap/non-modal floating editor, honest sequential Composer queuing with IME `isComposing` guard, and zero-height-jump (`<= 1px`) `.cy-drill` inline expansion with focus return.
- Static check `check:ui-feel`, structure test `workbench-structure.test.ts`, and Playwright guardrail `test:feel` (WCAG 2.2 AA + `>= 24×24px` hit targets) MUST pass 100%.

### VI. Creator Plain-Language, Ledger Integrity & Side-Effect Safety

- User-visible UI MUST NEVER expose internal tool names (`vw_*`, `mcp__*`), internal field identifiers (`role_id`, `productKind`, `active_leaf_id`, `view_kind`), raw JSON, absolute OS file paths, exclamation marks, or boilerplate pleasantries.
- LLM telemetry MUST strictly separate `output_tokens` and `reasoning_tokens` and enforce database-level deduplication by `dedupe_key`.
- Once a step causes a write side effect or billable submission, cross-account/cross-endpoint automatic retry MUST NOT occur; `ambiguous` media states MUST fail-closed inline inside the triggering employee's viewport/editor and `attention_queue` for manual verification, and UI MUST NOT offer retry or pool-switch actions.
- `git commit`, `git push`, and `git tag` MUST NOT run without explicit user authorization.

## Visual Charter: Single D65 Optical Darkroom & R2 Redesign Authority

1. **Single Dark Polarity & Zero Stray Hexes**: Meridian MUST enforce a single D65 obsidian darkroom polarity (`check:ui-feel` and `test:feel` enforce `data-theme="dark"`). `light-dark()`, daylight mode toggles (`[data-theme="light"]`, `[data-color-scheme="light"]`), and glaring solid-white primary buttons MUST NOT exist in runtime code. Hardcoded hex color literals outside `apps/web/src/design/tokens.css` (and the strict `#4c8df6` telemetry allowlist in `telemetry.css` and `quota-fixtures.ts`) MUST be eliminated to `0`. `docs/specs/CONSTITUTION.md`, `docs/specs/FEEL_SPEC.md`, and `docs/specs/IA_AND_UI_DESIGN.md` MUST stay converged as the sole UI authority.
2. **Six-Layer Neutral Surface Ladder (3A Depth Refinement Permitted)** (single source in `apps/web/src/design/tokens.css`, shared by `video-{canvas,director,editors}.css`; `--surface-stage` maps to CSS root token `--surface: #0b0c0e` and `--vw-stage`):
   - `--surface-monitor: #0A0B0E` (monitor frame, `--monitor-pure: #000000` pure black playback)
   - `--surface-stage: #0B0C0E` (CSS `--surface`, stage floor, canvas dot-grid, timeline bed)
   - `--surface-panel: #121417` (single titlebar, left/right rail surfaces)
   - `--surface-strip: #16191F` (optical strip, docks, recessed controls)
   - `--surface-card: #181B20` (cards, canvas nodes, inputs; subtle card gradient `--surface-card-top: #1E2229` / `--surface-card-bot: #171A20`)
   - `--surface-raise: #20242B` (hover and elevated popovers; transport controls `--transport-bg: #22262E`)
   - **R2 Static Redesign Unlock & Pinned Direction**:
     - **Pinned Direction (Authoritative)**: Single-polarity **D65 Obsidian Darkroom** (`data-theme="dark"` with Tungsten Amber `#E59A38` primary focus, Film Cyan `#38A39D`, Signal Vermilion `#E0483E`), benchmarked strictly against **Claude Code Desktop** (restrained conversation flow & progressive disclosure), **Figma** (infinite canvas & edge-rail density), **DaVinci Resolve** (darkroom monitor & compact timeline director), and **Grok Bot** (high-SNR streaming cadence & inline live viewport), realized via the **Left Vertical Plugin Stack + Dynamic `Departments -> Employees` Tree | Dynamic `code`/`video` Center Viewport | Context-Coupled Right Panel | TitleBar Top-Right Floating `agy-lens` Capsule** architecture. Phase 3A sessions (`refactoring-ui` and `impeccable`) MUST treat this Constitutional Pinned Direction as authoritative without triggering `init` or direction-clarification prompts.
     - Within the single D65 darkroom polarity and neutral surface tokens above, Phase 3A MAY refine visual hierarchy, card surface depth (tonal step separation, `--rim-top`/`--rim-float` specular highlights, and soft ambient shadow on floating drawers/popovers), typography breathing room (scale, line-height, vertical rhythm, wider reading/form columns), linear SVG icon polish, information density (progressive disclosure reducing simultaneous button noise), unified 4-tier button grammar across shell/overlays/video (`.vw-btn*` -> `.btn-*`), and the 3-column dynamic layout, then converge `IA_AND_UI_DESIGN.md` and `FEEL_SPEC.md`.
3. **Single Primary Accent, Accessibility Floor & Telemetry Chart Isolation**:
   - Interactive primary focus MUST use Tungsten Amber `#E59A38` (bright `#F5C378`; switch knob `--switch-knob: #FFFFFF`); audio/ready MUST use Film Cyan `#38A39D`; playhead/snap guides/errors MUST use Signal Vermilion `#E0483E`, with `--crit-soft: #F27D75` for WCAG AA (`>= 4.5:1`) error foreground text on darkroom cards, and `>= 24×24px` interactive hit targets (`WCAG 2.5.8`).
   - Legacy Google Blue (`#4c8df6`) MUST NOT appear outside quantitative telemetry charts (`--c-*` / `--t-*` / `--q-*` tokens are strictly confined to the floating `agy-lens` telemetry matrices, heatmaps, and pool indicators; non-telemetry switches `.dk-switch-track` MUST use `--accent`, while active track & failover pills may use amber/cyan/vermilion semantic tints).
4. **Structural Visual Noise Prohibitions**:
   - MUST NOT animate `all`, `width`, `height`, `left`, `top`, `grid-template-columns`, or `grid-template-rows` via CSS/inline `transition`;
   - MUST NOT place single-sided colored vertical accent stripes (`border-left: 2px|3px|4px solid` or `inset 2px 0 0`) inside rounded cards;
   - MUST NOT nest bordered boxes excessively inside bordered boxes (max 1 visible border layer per module; separate with spacing and hairline borders);
   - MUST NOT use ALL-CAPS wide-tracked eyebrow labels, neon outer glows, heavy drop shadows, or large frosted-glass blur blocks;
   - MUST NOT use native `<dialog>`, raw `<select>`, or imperative browser popups;
   - MUST NOT use decorative emoji or `⏸` / `✓` text characters instead of linear SVG icons;
   - MUST NOT introduce dual Google-blue/amber token sets, double topbars (`.vw-topbar` inside Video Studio), cramped horizontal button rows at the top of the narrow Left Rail, or dual wide left rails (>48px primary nav squeezing the stage alongside the video drawer).

## Engineering & Verification Guardrails

| Red Line | Active Automated Gates | Tracked Verification & Enforcement Gaps |
| :--- | :--- | :--- |
| **Red Line 1** (Clean-Room / Zero Symlinks & Shims & `@deepseek-ai/*`) | `apps/web`: `check:ui-feel`, `workbench-structure.test.ts`; `workers/video-node`: `worker.test.ts` (`Exit Gate #1`); workspace DAG & reparse-point hygiene gates active | Re-run full-repo static hygiene scan prior to each release |
| **Red Line 2** (D65 Darkroom, Zero Stray Hexes & 3B Motion Protection) | `npm --workspace=apps/web run check:ui-feel` (0 hex outside `tokens.css` + telemetry allowlist, layout transition ban, native control ban), `workbench-structure.test.ts`, `npm --workspace=apps/web run test:feel` (`feel-guardrails` + `a11y-keyboard` WCAG 2.2 AA) | Update `test:feel` assertions for dynamic 3-column employee viewports, vertical left plugins, context-coupled right panel, and floating `agy-lens` capsule while keeping 3B motion physics zero-drift |
| **Red Line 3** (Zero `.meridian/` / `.vw/` & Mutual Non-Containment) | `os-core::path_guard`, `studio-code` worktree/path_guard tests, `studio-video` trash/path_guard tests, `studio-video-bridge` `zero_node`/`one_shot` tests, `workers/video-node` `remotion-runner.test.ts` & `worker.test.ts`; `.meridian-data` CWD fallback removed in `state.rs` & mutual non-containment enforced in `crates/os-app/src/catalog/workspace.rs` | Maintain containment tests covering `MERIDIAN_DATA_DIR`, `worktree_root`, and `isolated_home` |
| **Red Line 4** (`IPC_CONTRACT.md` Parity & Unidirectional DAG) | `IPC_CONTRACT.md` reconciled (69 commands, 4 events, 5 migrations); `os-runtime` zero `studio-*` dependency; `lib/bridge/` sole `invokeKernel`/`__TAURI_INTERNALS__` boundary; `cargo test` (`ipc_tests`); `bridge-ipc.test.ts` | Enforce §4.2 three-way registration for `0005_departments_and_employees.sql` and commands #54–#69 |

## Governance

- **Supremacy**: This Constitution (synchronized identically between `.specify/memory/constitution.md` and `docs/specs/CONSTITUTION.md`) supersedes all prior repo drafts, local workarounds, and conflicting auxiliary documentation. Every Spec Kit workflow (`/speckit-specify`, `/speckit-plan`, `/speckit-tasks`, `/speckit-analyze`, `/speckit-checklist`, `/speckit-implement`) and PR review MUST verify compliance with Principles I–VI and the Visual Charter.
- **Amendment Procedure**:
  1. Submit a written amendment proposal specifying target clauses, empirical/architectural rationale, compatibility impact, and updated verification gates. Any change to `docs/specs/FEEL_SPEC.md` hard parameters, `docs/specs/IPC_CONTRACT.md` contracts, or `docs/specs/IA_AND_UI_DESIGN.md` spatial contracts MUST follow this exact procedure.
  2. Obtain explicit approval from the project owner/user before editing any frozen spec file.
  3. Update `.specify/memory/constitution.md` and `docs/specs/CONSTITUTION.md` together with 100% red-line parity, synchronized automated gates, and updated `Version` / `Last Amended` metadata.
- **Versioning Policy**: Semantic versioning (`MAJOR.MINOR.PATCH`):
  - `MAJOR`: Backward-incompatible principle removals, red-line relaxations, or redefinitions.
  - `MINOR`: New principle/red-line added, missing red-line locked, or materially expanded enforceable rules.
  - `PATCH`: Non-semantic clarifications, typo fixes, or pointer/reference alignment.
- **Compliance Review**: No feature implementation or refactor is complete until relevant red-line gates pass without skipping or weakening assertions.

**Version**: 2.1.0 | **Ratified**: 2026-12-07 | **Last Amended**: 2026-12-07

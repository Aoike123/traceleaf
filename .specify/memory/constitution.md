# Meridian Constitution

> Canonical Sync Mirror of [`docs/specs/CONSTITUTION.md`](../../docs/specs/CONSTITUTION.md) (Constitutional Lock v1.2.1). Both documents MUST remain 100% synchronized on every red line, frozen visual rule, scope boundary, and governance rule.

## Core Principles

### I. Clean-Room Native Fusion & Zero Legacy Glue (Red Line 1)

- Whole-directory copies from `video-workbench`, `agy-hub`, or `agy-lens` MUST NOT occur anywhere in Meridian.
- Cross-module or cross-repo symlinks, directory junctions, NTFS reparse points, and `file:` local dependency links pointing outside Meridian MUST NOT exist in `crates/`, `apps/`, `workers/`, or `docs/`.
- `/vw-api/*` HTTP shims, DSH Cordis host glue (`@deepseek-ai/dsh-*`, `@deepseek-ai/cordis`, `dsh-core-runtime`, `dsh-shell`, `cordis.patch.yml`, `adapter/dsh.ts`), `@deepseek-ai/*` package dependencies, and cross-stack glue layers MUST NOT be introduced anywhere in the workspace (`Cargo.toml`, `package.json`, lockfiles, or source code).
  - Track B (`crates/os-runtime`) support for `dsh` (`CliBackend::Dsh`) MUST remain strictly an isolated subprocess stdio protocol adapter for a user-installed external CLI executable and MUST NEVER introduce `@deepseek-ai/*` npm dependencies or Cordis runtime coupling.
- `apps/web` MUST NOT depend on or import `remotion` or `@remotion/*` packages. Remotion bundling and export rendering MUST remain strictly isolated in the on-demand one-shot child process `workers/video-node/src/remotion-runner.ts` over stdio NDJSON (`RENDER_PROTOCOL_VERSION = 1`), with zero persistent local control port.
- Local reverse proxies MUST NOT be used; Track A MUST connect directly in-process via official upstream protocols and Track B MUST invoke official CLIs under isolated `HOME` or isolated API-key environments.

### II. Contract-First IPC & Unidirectional Crate DAG (Red Line 4)

- **`docs/specs/IPC_CONTRACT.md` as Sole IPC Authority (53 Commands + 4 Events + 4 Migrations)**: All frontend-to-backend capabilities MUST strictly conform to the Rust DTOs, all **53** registered Tauri Commands (33 baseline commands including `list_pool_strategies` and `set_pool_strategy`, plus 20 Phase 2 commands), **4** `os://*` event channels (`os://attention-updated`, `os://telemetry-updated`, `os://runtime-event`, `os://runtime-lagged`), and **4** SQLite migrations (`0001`–`0004`) declared in `docs/specs/IPC_CONTRACT.md` (`apps/desktop/src-tauri/src/{lib.rs,commands.rs}` & `crates/os-app/src/dto.rs` ↔ `apps/web/src/lib/bridge/`).
- UI components, action helpers, and studio ports (`apps/web/src/{app,shell,stages,studios}`, `lib/thread-actions.ts`, `studios/*/ports/*`) MUST NOT access `window.__TAURI_INTERNALS__` or call `invokeKernel` directly outside `apps/web/src/lib/bridge/`. `fork_thread`, `studio_call_tool`, and `convertFileSrc` MUST be wrapped exclusively inside `apps/web/src/lib/bridge/`, and undocumented IPC commands or out-of-band HTTP/WebSocket backdoors MUST NOT exist.
- **Three-Way Parity Mandate**: `docs/specs/IPC_CONTRACT.md`, Tauri/DTO bindings, and `apps/web/src/lib/bridge/` MUST stay 100% synchronized across all 53 command signatures, payload/return structs (including `browser_capture_to_thread -> BrowserCaptureResult`), and migration indices.
- **Isomorphic Web Preview**: Web preview mode without the Rust kernel MUST share the isomorphic in-memory adapter in `apps/web/src/lib/bridge/` and MUST NOT hardcode fake business payloads, empty "discovery market" placeholders, or fabricated success receipts inside UI components; runtime UI modules MUST NOT directly import `preview-data` or `workspace-fixtures`.
- **Strict Unidirectional Cross-Crate DAG (`crates/os-*` MUST NOT reverse-depend on `studio-*`)**:
  - OS kernel crates (`crates/os-core`, `crates/os-db`, `crates/os-pool`, `crates/os-telemetry`, `crates/os-governance`, `crates/os-scheduler`, `crates/os-studio-sdk`, `crates/os-runtime`) MUST NEVER depend on any `crates/studio-*` crate (`studio-code`, `studio-video`, `studio-video-drivers`, `studio-video-bridge`) in either `[dependencies]` or `[dev-dependencies]`. Cross-studio coordination MUST pass solely through `os-studio-sdk` traits (`StudioPlugin` / `StudioRegistry`).
  - `crates/os-app` (`MeridianApp`) is strictly bounded as the host-agnostic Application Composition Root / Facade above `os-*` kernel crates and `studio-*` plugins; NO OS kernel crate may depend on `os-app` or `studio-*`.
  - Tracked audit debt: `crates/os-runtime/Cargo.toml` currently holds `[dev-dependencies] studio-code`; adding any new `crates/os-*` → `studio-*` dependency is strictly forbidden, and this dev-dependency MUST be replaced by an in-crate mock `StudioPlugin`.

### III. Zero Hidden Metadata in User Workspaces (Red Line 3)

- Meridian MUST keep every user code repository and video project directory 100% pure and MUST NEVER write `.meridian/`, `.vw/`, hidden state directories, temporary config databases, trash ledgers, Git worktree checkouts, CLI isolated `HOME` directories, or render staging artifacts inside any user workspace.
- All runtime state (`meridian.db`, `CredentialVault`, `cli-homes/`, `worktrees/`, `ManagedTrashStore`, AssetHub storage, and render staging) MUST reside strictly under host-controlled `data_dir` or OS temp directories.
- Path guards (`os_core::path_guard`, `studio_code::path_guard`, `studio_video::path_guard` / `ManagedTrashStore`, and `workers/video-node/src/path-guard.ts`) MUST reject `.meridian` / `.vw` path segments, `..` traversal, UNC paths, NUL bytes, and symlink/junction escapes. `data_dir` and all registered workspace roots MUST be **mutually non-containing** (`apps/desktop/src-tauri/src/state.rs`, `crates/os-app/src/{lib.rs,catalog_service.rs}`), and `state.rs` MUST NEVER silently fall back to writing `.meridian-data` inside a user workspace CWD when `app_data_dir` is absent.

### IV. Six Non-Overlapping Scope Boundaries (Frozen)

- **Project as Container, Not Tab**: A workspace directory is the single physical source of truth for one production or one repository.
- **Canvas vs Director Separation**: Canvas manages spatial relationships (Figma spacious density) while Director manages timeline and final cut (Resolve compact density); they share the workspace and undo stack but MUST NOT share selection semantics or Group models.
- **AssetHub vs Project In-Library Separation**: Top-level `片库` manages cross-project global assets (templates, `voice.timbre`, shared media, trash, apply-to-project); project left-drawer `已入库` MUST remain strictly read-only audition and drag-reuse.
- **Workshop vs Strategy vs Guardrails vs Engines Separation**: `做法库` owns step chains, versions, gates, and legacy Skill sanitization; `分工方案` owns role-routing drafts applied explicitly; `全局执行护栏` owns immediate global safety posture; `引擎与模型` owns providers, credentials, keys, and speed tests.
- **In-Thread Browser Collaboration**: Browser sessions MUST bind strictly to a single run (`run_id / thread_id`) as an embedded sticky in-thread viewport (`null` when idle) and MUST NOT become a standalone top-level browser page.
- **Cleanup Inside History Subview #4**: Session cleanup MUST live exclusively in the 4th segment of Right-Rail `历史` (`按总量 | 按会话 | 会话列表 | 清理`) and MUST NOT become a standalone top-level cleanup page.

### V. Immutable Interaction Feel & Physical Motion Spec (Red Line 2)

- `docs/specs/FEEL_SPEC.md` hard parameters for interaction feel, layout geometry, timecode/pagination rules, and physical motion MUST NOT be modified without completing the formal Governance Amendment Procedure in this Constitution.
- Protected frozen parameters include, without limitation:
  - Curves & timing: `cubic-bezier(0.16, 1, 0.3, 1)` (`130ms / 150ms / 220ms`), telemetry `cubic-bezier(0.22, 1, 0.36, 1)` (`150ms` hover, `220–280ms` bloom), worked-blocks `240ms`, strict layout transition ban (`all|width|height|grid-template-*`), and `scrollbar-gutter: stable`.
  - Shell & Video Studio geometry: single `40px` titlebar + `26px` optical strip, Video auto-compact `48px` left rail, `>= 65%` main stage width at `1440px`, `40px` edge-docked rail strips, `Shift+\` focus mode & strict `Esc` unwind stack, `24px/120px` dual-frequency canvas grid, `>= 3px` marquee threshold, `44px` auto-pan margin (`14px/frame`), `6/cam.k` snap, `20px` pins (`26px` offset), `320×240` non-modal editor, timeline `clamp(164px, 28vh, 260px)` (`150px` min, `44px` track header, `12px` lead-in).
  - In-thread browser & telemetry instruments: `.stream-browser-anchor` (`min(42vh, 360px)`, `32px` status + `34px` toolbar), bottom Dock limits (`220px / 180px`), honest sequential Composer (`44px–168px`), `100-dot (20×5, max 340px)`, `20-dot` quota meters, zero-height-jump `10×3` `cy-drill` (`scaleX(0.18) -> scaleX(1)`), and pageless progressive loading (`8 + 16` / `16 + 32`).
- Static check `check:ui-feel`, structure test `workbench-structure.test.ts`, and Playwright guardrail `test:feel` MUST pass 100%; unverified numeric thresholds in `FEEL_SPEC.md` MUST be tracked as verification gaps rather than relaxing the spec.

### VI. Creator Plain-Language, Ledger Integrity & Side-Effect Safety

- User-visible UI MUST NEVER expose internal tool names (`vw_*`, `mcp__*`), internal field identifiers (`role_id`, `productKind`, `active_leaf_id`), raw JSON, absolute OS file paths, exclamation marks, or boilerplate pleasantries.
- LLM telemetry MUST strictly separate `output_tokens` and `reasoning_tokens` and enforce database-level deduplication by `dedupe_key`.
- Once a step causes a write side effect or billable submission, cross-account/cross-endpoint automatic retry MUST NOT occur; `ambiguous` media states MUST fail-closed into the CEO Inbox for manual verification, and UI MUST NOT offer retry or pool-switch actions.
- `git commit`, `git push`, and `git tag` MUST NOT run without explicit user authorization.

## Visual Charter: Single D65 Optical Darkroom

1. **Single Dark Polarity & Zero Stray Hexes**: Meridian MUST enforce a single D65 obsidian darkroom polarity (`check:ui-feel` and `test:feel` enforce `data-theme="dark"`). `light-dark()`, daylight mode toggles (`[data-theme="light"]`, `[data-color-scheme="light"]`), and glaring solid-white primary buttons MUST NOT exist in runtime code. Hardcoded hex color literals outside `apps/web/src/design/tokens.css` (and the strict `#4c8df6` telemetry allowlist in `telemetry.css` and `quota-fixtures.ts`) MUST be eliminated to `0`. Superseded legacy UI documents (`PRODUCT.md`, `DESIGN.md`, `docs/design/ui-architecture.md`, `docs/roadmap.md`) have been pruned/replaced in Phase 0 so zero conflicting `34px` titlebar, `232px` left-rail, `#ededef` button, or daylight directives remain; `docs/specs/CONSTITUTION.md`, `docs/specs/FEEL_SPEC.md`, and `docs/specs/IA_AND_UI_DESIGN.md` are the sole UI authority.
2. **Six-Layer Neutral Surface Ladder** (single source in `apps/web/src/design/tokens.css`, aliased by `video-darkroom.css`; `--surface-stage` maps to CSS root token `--surface: #0b0c0e` and `--vw-stage`):
   - `--surface-monitor: #0A0B0E` (monitor frame, `--monitor-pure: #000000` pure black playback)
   - `--surface-stage: #0B0C0E` (CSS `--surface`, stage floor, canvas dot-grid, timeline bed)
   - `--surface-panel: #121417` (single 40px titlebar, left/right rail surfaces)
   - `--surface-strip: #16191F` (26px optical strip, docks, recessed controls)
   - `--surface-card: #181B20` (cards, canvas nodes, inputs; subtle card gradient `--surface-card-top: #1E2229` / `--surface-card-bot: #171A20`)
   - `--surface-raise: #20242B` (hover and elevated popovers; transport controls `--transport-bg: #22262E`)
3. **Single Primary Accent, Accessibility Floor & Telemetry Chart Isolation**:
   - Interactive primary focus MUST use Tungsten Amber `#E59A38` (bright `#F5C378`; switch knob `--switch-knob: #FFFFFF`); audio/ready MUST use Film Cyan `#38A39D`; playhead/snap guides/errors MUST use Signal Vermilion `#E0483E`, with `--crit-soft: #F27D75` for WCAG AA (`>= 4.5:1`) error foreground text on darkroom cards, and `>= 24×24px` interactive hit targets (`WCAG 2.5.8`).
   - Legacy Google Blue (`#4c8df6`) MUST NOT appear outside quantitative telemetry charts (`--c-*` / `--t-*` / `--q-*` tokens are strictly confined to right-rail telemetry matrices, heatmaps, and pool indicators; non-telemetry switches `.dk-switch-track` MUST use `--accent`).
4. **Ten Visual Noise Prohibitions**:
   - MUST NOT animate `all`, `width`, `height`, `grid-template-columns`, or `grid-template-rows` via CSS/inline `transition`;
   - MUST NOT place single-sided colored vertical accent stripes (`border-left: 2px|3px|4px solid` or `inset 2px 0 0`) inside rounded cards;
   - MUST NOT nest bordered boxes inside bordered boxes (max 1 visible border layer per module; separate with spacing and `1px solid var(--line)`);
   - MUST NOT use ALL-CAPS wide-tracked eyebrow labels, neon outer glows, heavy drop shadows, or large frosted-glass blur blocks;
   - MUST NOT use native `<dialog>`, raw `<select>` (outside whitelisted single-line settings if explicitly exempted), or imperative browser popups;
   - MUST NOT use decorative emoji or `⏸` / `✓` text characters instead of linear SVG icons;
   - MUST NOT introduce dual Google-blue/amber token sets, double topbars (`.vw-topbar` inside Video Studio), or dual wide left rails (>48px primary nav squeezing the stage alongside the video drawer).

## Engineering & Verification Guardrails

| Red Line | Active Automated Gates | Tracked Verification & Enforcement Gaps |
| :--- | :--- | :--- |
| **Red Line 1** (Clean-Room / Zero Symlinks & Shims & `@deepseek-ai/*`) | `apps/web`: `check:ui-feel`, `workbench-structure.test.ts`; `workers/video-node`: `worker.test.ts` (`Exit Gate #1`) | Extend `worker.test.ts` with symlink & `/vw-api/` checks; add workspace CI gate scanning `crates/` & `apps/desktop/` for reparse points and forbidden tokens |
| **Red Line 2** (`FEEL_SPEC.md` Lock, D65 Darkroom & Zero Stray Hexes) | `npm --workspace=apps/web run check:ui-feel`, `workbench-structure.test.ts`, `npm --workspace=apps/web run test:feel`; Phase 0 aligned 4-product baseline & purged conflicting legacy docs | Phase 3A-FE/3B-FE/4 enforcement: zero hardcoded hexes outside `tokens.css` + strict allowlist in `check-ui-feel`, GPU `transform` compositing, 5-tier `Esc` & `Shift+\`, zero-jump `cy-drill`, and Playwright WCAG 2.2 AA gates |
| **Red Line 3** (Zero `.meridian/` / `.vw/` & Mutual Non-Containment) | `os-core::path_guard`, `studio-code` worktree/path_guard tests, `studio-video` trash/path_guard tests, `studio-video-bridge` `zero_node`/`one_shot` tests, `workers/video-node` `remotion-runner.test.ts` & `worker.test.ts` | Phase 2A enforcement: eliminate `.meridian-data` CWD fallback in `apps/desktop/src-tauri/src/state.rs` and enforce mutual non-containment of `data_dir` and registered workspaces in `crates/os-app` |
| **Red Line 4** (`IPC_CONTRACT.md` 53-Command Parity & Unidirectional DAG) | Phase 0 reconciled `IPC_CONTRACT.md` (53 commands, 4 events, 4 migrations); `apps/desktop`: `cargo test` (`ipc_tests`); `apps/web`: `bridge-ipc.test.ts`, `workbench-structure.test.ts` | Phase 2A/2B enforcement: remove `crates/os-runtime` `[dev-dependencies] studio-code` + add Cargo DAG / reparse CI gate; sync `UpsertPoolEndpointRequest.secret`, wrap `fork_thread`, `studio_call_tool`, `convertFileSrc` in `lib/bridge/`, and forbid `invokeKernel`/`__TAURI_INTERNALS__` outside `lib/bridge/` |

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

**Version**: 1.2.1 | **Ratified**: 2026-12-07 | **Last Amended**: 2026-12-07

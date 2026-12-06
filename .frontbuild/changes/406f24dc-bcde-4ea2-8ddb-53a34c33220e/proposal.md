# 提案与迭代约定

- **变更编号**：`{{CHANGE_ID}}`
- **基线模式**：沿用现有基线 `Resume existing baseline` / 导入旧基线 `Import legacy baseline` / 新建风格锚点 `New style anchor`
- **范围**：{{Shells/pages × Themes (dark/light/both) × Viewports (e.g. 1280x720 / 1440x900 / 1920x1080)}}
- **评审维度**：`{{P1, P2[, P3, P4, P5]}}`
- **截图环境等级与执行通道**：`{{Tier 0 / Tier 1 (native runner) / Tier 2 (dual-lane: Lane A pool + Lane B serial motion)}}`
- **通过条件**：`{{avg / per_screen >= 9.50}}` 且 `0 P0`（产品与截图环境均无阻断）
- **迭代节奏**：最多 `{{正整数，例如 3}}` 轮；每轮暂停 `{{yes / no}}`；第一步 `{{fix-first / audit-first}}`
- **交付**：执行一次最终验证，将规格增量归档到 `baseline/spec.md`，清理中间轮次，仅在本地提交本次范围内的变更（禁止 `git push`）

## 目标与范围

- {{1–3 core objectives or inherited roadmap phases}}

## 必须保持的约束

- {{e.g. preserve host frame slots, keep `/api/*` contracts intact, never touch pre-existing dirty files}}

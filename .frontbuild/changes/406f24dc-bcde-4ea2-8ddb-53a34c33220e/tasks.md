# 分批任务与文件归属

> 分两批实施。由单一负责人在 A 批完成共享基础层，再由 B 批负责人并行修改互不重叠的界面文件。完成后勾选 `[x]`，并关联对应的缺陷或规格编号。

## A 批 · 共享基础层（单人负责，在 B 批之前完成）

- **负责人**：`worker-shared`
- **负责文件**：`{{tokens / base-style / shared primitives}}`
- [ ] `T-A1`：{{Update shared tokens or primitives}} *（对应 `SPEC-*` / `P0-*`）*

## B 批 · 各界面模块（文件范围互不重叠）

### B1 组 · {{Module}}

- **负责人**：`worker-b1`
- **负责文件**：`{{disjoint component/style paths}}`
- [ ] `T-B1`：{{Targeted UI/component fix}} *（对应 `SPEC-*` / `P1-*`）*

### B2 组 · {{Module}}

- **负责人**：`worker-b2`
- **负责文件**：`{{disjoint component/style paths}}`
- [ ] `T-B2`：{{Targeted UI/component fix}} *（对应 `SPEC-*` / `P1-*`）*

## 验证步骤（中间轮次仅执行快速验证）

- 快速验证：`{{typecheck + lint/consistency + build}}`
- 截图验证：`{{selected & unpruned dual-lane fixture commands}}`

# Delta for thread-employee-scoping-and-notices

## MODIFIED Requirements

### Requirement: End-to-End Employee Scoping on Threads and Delegation
`Thread`, `CreateThreadSpec`, `ThreadSummary`, and `DelegationResolveReq` SHALL enforce strict `(studio_id, workspace_id, employee_id)` triplet scoping across backend config resolution and frontend `selectScopedThread` / `KernelSessionContext` shortcuts, restrict legacy `employee_id IS NULL` auto-claim or fallback strictly to unique (`COUNT(*) == 1`) `(studio_id, workspace_id, role_id)` matches, and verify employee ownership on `switch_thread_combo_hub`.

#### Scenario: Two employees sharing a workspace and studio stay isolated
- **WHEN** two employees with the same `role_id`, `studio_id`, and `workspace_id` have distinct `employee_id` values and separate threads
- **THEN** each thread resolves its own employee's `method_id`, `combo_hub_id`, and `model_hub` without cross-contamination, and `find_employee_for_request` never borrows an employee bound to another workspace

#### Scenario: Multiple same-role employees never cross-bind an unowned legacy thread
- **WHEN** two employees share `(studio_id, workspace_id, role_id)` and a legacy thread has `employee_id IS NULL`
- **THEN** neither backend auto-claim nor frontend `selectScopedThread` assigns or shares that unowned thread across those employees

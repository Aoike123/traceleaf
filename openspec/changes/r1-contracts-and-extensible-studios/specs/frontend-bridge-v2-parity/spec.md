# Spec Delta

## MODIFIED Requirements

### Requirement: Dynamic Organization, ComboHub, and Endpoint Contracts
The contracts layer SHALL define `ExecutionTrack` (`'native' | 'external_cli' | 'adaptive'`), `DepartmentRecord`, `EmployeeRecord`, `ComboHubRecord`, `MethodComboBinding`, `RoleCombinationSlot`, `UsagePriority`, `ParamPriority`, `ExecutionBaseline`, `ProbeEndpointResult`, `PoolEndpoint.credential_bound?`, `StudioDescriptor`, `DriverDescriptor`, `BootstrapState.{departments,employees,combo_hubs,method_combo_bindings,studio_descriptors,media_driver_descriptors,cli_presets}`, `EmployeeViewKind = StudioId`, `AttentionItem.thread_id: string | null`, `McnAccount.calendar[].run?: PlaybookRun | null`, and `ThreadSummary.{employee_id,combo_hub_id,usage_priority,usage_priority_explicit,pinned_pool_id}`, enforce `NotFound` error parity in `switchThreadComboHub` preview fallback, support dynamic `StudioDescriptorRegistry` stage/form/provider rendering without hardcoded `'code' | 'video'` or closed driver/CLI arrays, and omit `'ceo'` role requirements from production contracts.

#### Scenario: No hardcoded pool_api_sticky fallback strings in core bridge helpers
- **WHEN** `forkThread`, `sendTurn`, `listThreadNodes`, `switchBranch`, or `togglePoolEndpoint` execute in browser preview mode
- **THEN** fallback tracks and pool metadata are derived dynamically from preview pools/threads without hardcoded `'pool_api_sticky'` fallback strings in `core.ts`

#### Scenario: Preview switchThreadComboHub rejects unknown thread_id
- **WHEN** `switchThreadComboHub` is invoked in preview mode for a nonexistent `thread_id`
- **THEN** it throws a `NotFound` error matching backend `org_service` behavior

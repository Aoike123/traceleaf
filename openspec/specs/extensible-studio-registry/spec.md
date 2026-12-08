# extensible-studio-registry Specification

## Purpose

Enables third-party and additional studio plugins, arbitrary validated `EmployeeViewKind` studio identifiers, and extensible media driver registries without modifying core routers, schemas, or IPC count.

## Requirements

### Requirement: Open Studio Registration and Capabilities Metadata
The system SHALL allow registering arbitrary studio plugins with validated `employees.view_kind` against live studios, expose `StudioCapabilities` and `studio_descriptors` in `BootstrapState`, and drive frontend studio UI registration (`registerBuiltinStudios.tsx`), endpoint parser metadata (`endpoints/parse.rs`), and endpoint forms (`AddServiceDrawer.tsx`) from host-provided descriptors rather than closed lists.

#### Scenario: Registering and persisting a third studio end-to-end
- **WHEN** a host registers a third studio plugin with `id = "research"`, persists an employee with `view_kind = "research"`, reopens the database from disk, creates a method with `scope = "research"`, and dispatches a studio tool call
- **THEN** the database migration accepts `"research"`, bootstrap returns `"research"` in `studios` and `studio_descriptors`, and tool dispatch executes on the `"research"` plugin

#### Scenario: Rejecting an unregistered studio ID on employee creation
- **WHEN** `upsert_employee` receives a `view_kind` that is not registered in the live studio registry
- **THEN** the application rejects the request with an invalid-argument error instead of persisting an orphan studio identifier

#### Scenario: Registered studios and drivers populate descriptor-driven UI forms cleanly
- **WHEN** host `BootstrapState` provides `studio_descriptors` and `media_driver_descriptors`
- **THEN** `registerBuiltinStudios.tsx` and `AddServiceDrawer.tsx` consume host-supplied descriptor metadata cleanly while preserving fallback defaults

### Requirement: Extensible Media Driver Registry and Bootstrap Delivery
`MediaDriverRegistry` SHALL support fallible dynamic registration (`try_register`) of additional `MediaDriver` implementations beyond the eight built-in drivers without panicking on duplicates, `AppOptions` SHALL expose `extra_studios`, `extra_role_tools`, `extra_media_drivers`, `extra_llm_protocols`, and `extra_cli_protocols`, `try_run_with_options(AppOptions)` SHALL configure custom desktop launches, and `BootstrapState` SHALL expose `media_driver_descriptors`, `cli_presets`, `llm_protocol_descriptors`, and `cli_protocol_descriptors` while preserving the 69-command Tauri IPC surface.

#### Scenario: Host-registered ninth media driver appears in descriptors
- **WHEN** a host registers a custom `MediaDriver` into `MediaDriverRegistry` via `try_register` / `AppOptions.extra_media_drivers`
- **THEN** `descriptors()` and `BootstrapState.media_driver_descriptors` include the custom driver alongside the built-in drivers, while duplicate driver IDs fail cleanly with an explicit validation error

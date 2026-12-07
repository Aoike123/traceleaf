# extensible-studio-registry Specification

## Purpose

Enables third-party and additional studio plugins, arbitrary validated `EmployeeViewKind` studio identifiers, and extensible media driver registries without modifying core routers, schemas, or IPC count.

## Requirements

### Requirement: Open Studio Registration and Capabilities Metadata
The system SHALL allow registering arbitrary studio plugins (such as `research`) with non-empty studio identifiers, relax database `employees.view_kind` validation to accept any non-empty trimmed studio ID, validate employee `view_kind` against registered studios at the application boundary, expose defaulted `StudioCapabilities` metadata on `StudioPlugin`, and include `studio_descriptors` in `BootstrapState`.

#### Scenario: Registering and persisting a third studio end-to-end
- **WHEN** a host registers a third studio plugin with `id = "research"`, persists an employee with `view_kind = "research"`, reopens the database from disk, creates a method with `scope = "research"`, and dispatches a studio tool call
- **THEN** the database migration accepts `"research"`, bootstrap returns `"research"` in `studios` and `studio_descriptors`, and tool dispatch executes on the `"research"` plugin

#### Scenario: Rejecting an unregistered studio ID on employee creation
- **WHEN** `upsert_employee` receives a `view_kind` that is not registered in the live studio registry
- **THEN** the application rejects the request with an invalid-argument error instead of persisting an orphan studio identifier

### Requirement: Extensible Media Driver Registry and Bootstrap Delivery
`MediaDriverRegistry` SHALL support dynamic registration of additional `MediaDriver` implementations beyond the eight built-in drivers, and `BootstrapState` SHALL expose `media_driver_descriptors` and `cli_presets` while preserving the 69-command Tauri IPC surface.

#### Scenario: Host-registered ninth media driver appears in descriptors
- **WHEN** a host registers a custom `MediaDriver` into `MediaDriverRegistry`
- **THEN** `descriptors()` and `BootstrapState.media_driver_descriptors` include the custom driver alongside the built-in drivers

# Rust dependency boundaries

Use explicit domain, application and I/O boundaries. Add crates only when a real
feature needs a separate boundary; these classifications are not a product roadmap.
The workspace's crates and their layers are listed in
[the architecture](../architecture.md#layers-and-crates).

| Layer | Responsibility | Allowed internal dependencies |
| --- | --- | --- |
| domain | Deterministic types, invariants and transitions | domain |
| contracts | Versioned external DTOs/events | contracts |
| platform | One choice per kind of cryptography, used by every layer above (`yulius-tls`: TLS providers) | none |
| application | Use cases, authorization decisions and ports | domain, contracts, application, platform |
| adapter | OS, network, storage, Git and provider I/O | domain, contracts, application, adapter, platform |
| interface | CLI/HTTP parsing and presentation conversion | contracts, application, platform |
| composition | Construction and configuration | all product layers |
| tooling | Engineering commands | any layer |

Every crate declares `[package.metadata.yulius] layer`. The repository checker
validates Cargo dependency directions, including renamed, build, dev and
platform-specific dependencies. Product crates cannot depend on tooling.
Domain crates permit only `thiserror` and `toml` as external dependencies (`toml` with only its
`std` and `parse` features: `yulius.toml` is read by a TOML 1.1 parser, no I/O, ADR-0360); update
the documented convention and checker together if a concrete need justifies more.
Intra-crate I/O and semantic purity remain review responsibilities.

Inject clocks, identifiers and side effects through application-owned boundaries.
Provider wire types remain in adapters. External contracts and persistence records
are separately versioned; a storage struct is not automatically a public API.
Use small typed constructors and traits at actual substitution points rather than
a global service locator or a trait for every struct.

The runtime, database, frontend, providers and deployment are chosen in SPEC-002 and the ADRs
(`docs/decisions/`); this file states the dependency rules they follow.

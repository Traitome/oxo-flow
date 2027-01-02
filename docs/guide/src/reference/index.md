# Architecture & Design Overview

The Architecture & Design section explains how oxo-flow works underneath: the workflow language it compiles, the DAG and execution engine, the environment and scheduler backends, the web platform and editor integrations, the AI companion, and the security and reference material that applies across the system.

These pages are for pipeline authors who want to understand a feature precisely, operators who need to reason about execution, and contributors or integrators working on the engine, web server, or editor. Most of them are reference material — read a page when you need to know how something behaves or why it is designed that way.

If you are learning oxo-flow, start with the [Tutorials](../tutorials/index.md) instead. Pages are grouped into five sub-groups in the navigation: the workflow language, the execution engine, the web/API/editor surface, the AI companion, and security and general reference.

---

## Workflow Language

| Page | What it documents |
|------|-------------------|
| [Workflow Format](workflow-format.md) | The complete `.oxoflow` TOML specification: syntax rules, sections, and design principles |
| [Wildcards](wildcards.md) | Pattern-based expansion of `{wildcard}` placeholders into concrete tasks |
| [Workflow Versioning](versioning.md) | The "the git ref is the version" model across provenance, module composition, and the workflow ecosystem |

---

## Execution Engine

| Page | What it documents |
|------|-------------------|
| [System Architecture](architecture.md) | The architectural map: workspace crates, workflow lifecycle, expansion, execution, scheduling, and the web and AI subsystems |
| [DAG Engine](dag-engine.md) | Dependency resolution, topological sorting, parallel groups, critical path, priority scheduling, and deadlock detection |
| [Environment System](environment-system.md) | Environment resolution and setup, backend implementations, resolver order, and environment identity and the workflow lock |
| [Execution Backends](execution-backends.md) | The static plan and the `ExecutorBackend` trait that maps it onto local and remote schedulers |
| [Cloud Storage](cloud-storage.md) | Transparent reading and writing of `s3://`, `gs://`, and `az://` URIs through pluggable storage backends |
| [Plugin System](plugin-system.md) | Compile-time plugin traits, registry, and manifest integrity checks (parsed but inert as of v0.39.0) |
| [Diagnostics Engine](diagnostics-engine.md) | Deterministic, non-AI failure analysis: runtime failure patterns and the `SCI-*` scientific preflight catalog |
| [Reporting System](reporting-system.md) | Composable report sections, core types, and HTML, JSON, and PDF output |
| [Run Lineage](run-lineage.md) | Lasting ids for runs and their attempts, the record beside the checkpoint, and what other tools can rely on |
| [Graph Subcommand Design](graph-subcommand.md) | The reader personas, granularity ladder, format matrix, and invariants behind `oxo-flow graph` |

---

## Web, API & Editors

| Page | What it documents |
|------|-------------------|
| [Web API](web-api.md) | The REST API: conventions, endpoints, structured errors, authentication, and the generated OpenAPI spec |
| [Web System Architecture](web-system-architecture.md) | The web control plane: design principles, domain modules, SPA interaction patterns, and the frontend stack |
| [GA4GH WES Surface](ga4gh-wes.md) | The eight GA4GH WES 1.1.0 operations served under `/ga4gh/wes/v1/...` and their documented deviations |
| [Webhooks](webhook.md) | The webhook client and its JSON notifications for workflow and rule execution events |
| [DAG Edit API](dag-edit-api.md) | Programmatic DAG editing with TOML round-tripping, validation, and undo/redo, behind the web canvas |
| [VS Code Extension](vscode-extension.md) | The first-party `traitome.oxo-flow` extension: syntax, completion, diagnostics, formatting, and CLI commands |

---

## AI Companion

| Page | What it documents |
|------|-------------------|
| [AI-Powered CLI](ai-cli.md) | The optional AI features: providers, `template --ai`, `ai explain`, AI-assisted validation and linting, and configuration |
| [AI Translation Layer](ai-translation.md) | Natural-language intent translated into validated `.oxoflow` pipelines through deterministic Core API endpoints |
| [Evaluate the AI Features](ai-eval.md) | The self-contained benchmark in `eval/` used to evaluate the AI surfaces |
| [Custom Skills](custom-skills.md) | User-defined knowledge and MCP tool skills, their format, discovery, and activation |

---

## Security & Reference

| Page | What it documents |
|------|-------------------|
| [Security Model](security.md) | The seven defense-in-depth layers, from shell-injection prevention to tenant execution isolation |
| [Licensing](license.md) | The per-crate licensing model, including the dual license for `oxo-flow-web`, and license verification |
| [Glossary](glossary.md) | Key terms, concepts, and diagnostic codes used throughout the documentation |
| [China Network Mirrors](china-mirrors.md) | Reachability findings and the recommended mirror stack for mainland-China networks |

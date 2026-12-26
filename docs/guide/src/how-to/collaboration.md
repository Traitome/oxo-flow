# Share and Version Pipelines Across a Team

This guide shows how to fork, diff, share, and import pipelines through the
web API — the collaboration primitives for working across users and teams.

## Overview

| Operation | Description | Endpoint |
|-----------|-------------|----------|
| Fork | Copy a pipeline to your workspace | `POST /api/pipelines/{id}/fork` |
| Diff | Compare two pipelines | `POST /api/pipelines/diff` |
| Share | Create a shareable link | `POST /api/pipelines/{id}/share` |
| Import | Import from share link | `POST /api/pipelines/import` |

## Fork

Create an independent copy of a pipeline in your workspace. The fork is a full
copy — changes to the original do not affect the fork, and vice versa.

```bash
# API — ownership comes from your session, so no user id is sent
curl -X POST http://localhost:8080/api/pipelines/pipeline-abc/fork

# Response
{
  "forked_id": "pipeline-def",
  "name": "my-analysis (fork)"
}
```

Forks record their lineage — the `forked_from` field tracks the source pipeline.

## Diff

Compare two pipelines and see what changed:

```bash
curl -X POST http://localhost:8080/api/pipelines/diff \
  -H "Content-Type: application/json" \
  -d '{"toml_a": "<workflow-a TOML>", "toml_b": "<workflow-b TOML>"}'

# Response
{
  "diffs": [
    {
      "path": "rules",
      "category": "rules",
      "description": "rule \"align\": shell command changed",
      "severity": "info"
    }
  ]
}
```

## Share

Create a shareable link for a pipeline:

```bash
curl -X POST http://localhost:8080/api/pipelines/pipeline-abc/share \
  -H "Content-Type: application/json" \
  -d '{"visibility": "link", "expires_in_days": 30}'

# Response
{
  "share_url": "oxo+http://lab.example.com:8080/share/abc123",
  "access_token": "abc123",
  "expires_at": "2026-01-11T00:00:00+00:00"
}
```

**Share URL scheme**: the web server has no native TLS — it speaks plain
HTTP, with TLS terminating at a reverse proxy when one is present. The
minted URL therefore reflects the actual transport: `oxo+http://` by
default, and `oxo+https://` only when you declare a public HTTPS origin:

- Set `OXO_FLOW_PUBLIC_URL=https://flows.example.com` and share URLs become
  `oxo+https://flows.example.com/share/<token>` (the declared authority
  replaces the local host/port guess). This is the setting for
  reverse-proxy deployments.
- URLs minted before this change (`oxo+https://…`) keep working — the
  import API accepts both schemes.

The share **request**'s `visibility` field accepts only `link` (or its
alias `public`); any other value — including the pipeline's own
`workspace` level — is rejected with `UNSUPPORTED_VISIBILITY`, because a
share token is by construction an anonymous read link. (This is separate
from the pipeline's own visibility, described under
[Permissions Model](#permissions-model).)
The share URL opens a public read-only landing page (see
[Share Landing Pages](#share-landing-pages) below); programmatic consumption
goes through the [import API](#import) below.

## Import

Import a pipeline from an `oxo+http://` or `oxo+https://` share link
(the token, not the scheme, is what the import validates):

```bash
curl -X POST http://localhost:8080/api/pipelines/import \
  -H "Content-Type: application/json" \
  -d '{"url": "oxo+http://lab.example.com:8080/share/abc123"}'

# Response
{
  "pipeline_id": "pipeline-xyz"
}
```

The `oxo+` protocol prefix makes share links explicit and unambiguous —
you can paste them into any tool and the intent is clear. The scheme after
it mirrors how the share was actually served (`oxo+http://` by default,
`oxo+https://` behind a declared public HTTPS origin), and both are
accepted on import.

**Import behavior**:

- Creates a full copy of the shared pipeline
- Records the source via `forked_from`
- Sets visibility to `private` by default
- Checks share expiration before allowing import

## Permissions Model

A simple three-state visibility model (`private`, `workspace`, `link`)
plus an admin override — enforced by one server-side predicate
(`domains::workflow::visibility::can_read_pipeline`), documented in the
[Web API reference](../reference/web-api.md#visibility-policy):

| Level | Access |
|-------|--------|
| Private | Only the owner (or an admin) can view/edit — the default for imported pipelines |
| Workspace | Readable by every signed-in user; writable only by the owner (or an admin) |
| Link | Not readable through the pipeline API; a minted share token grants anonymous read-only access |
| Admin | Can view all, manage users |

No nested RBAC. No group hierarchies. Simple and transparent.

## Share Landing Pages

A share link (`oxo+http(s)://host:port/share/<token>`) opens a public
read-only landing page — pipeline name/version, DAG shape, the full TOML,
the owner, expiry, and the most recent terminal run as provenance. **No
session is required to view it** (the token is the authorization). The
*Import into my workspace* action copies the pipeline to the acting user's
account (login required — the API enforces it).

Visibility is now enforced server-side: `private` pipelines are
owner/admin-only, `workspace` pipelines are readable (not writable) by
every authenticated user, `link` pipelines are reachable only through
their share token.

## Version History

Every save/update snapshots the previous pipeline content (up to 50
revisions). In the editor's History tab you can load any snapshot into
the editor or roll back — rollback preserves the current version as a new
revision, so nothing is ever lost.

## Audit Trail

Every audited state-changing API call (fork, share, import, run, …) is
recorded by the audit middleware — an audited non-GET request lands in
`audit_logs` with the acting user, method+path, and result. Read-only
computation POSTs (pipeline validate/parse/DAG/lint/…, data analysis, report
ask/visualize) are not recorded; saved-pipeline reads (`diff`/`export`/`search`),
reference discovery, and data verification are recorded (best-effort). View
audit logs via `GET /api/audit?days=7`.

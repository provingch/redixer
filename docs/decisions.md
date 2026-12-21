# Decisions

Architecture and API decisions that are easy to lose track of. Each entry
records the choice, the reason, and what it rules out.

## D1 — B1 is a delta on the running service

The repository already contains the original backend phases (redirect, Redis
cache, analytics worker, accounts, metrics) and is deployed. B1 therefore does
not rebuild anything: it adds the API contract, capability flags, a structured
error envelope, the `/api/me` alias and pagination to the existing handlers.

B1 does not touch the redirect path, the cache format or the database schema.
The additive columns for dynamic QR codes (`name`, `status`, `max_scans`,
`updated_at`) were first planned as inert columns in B1. They move to B2 and
ship with the behaviour that uses them, so no migration lands before it is
needed. `/api/capabilities` reports those features as unsupported until then.

PNG and PDF rendering are not part of the backend. The frontend draws styled
QR codes in the browser; the backend only serves SVG.

## D2 — OpenAPI is generated with utoipa

The document is generated from the handlers with `utoipa` 6.0.0 instead of
being written by hand:

- Released 2026-09-22, more than two weeks before adoption.
- MSRV 1.88, below the workspace's 1.94.
- MIT OR Apache-2.0; the only added dependency is the `utoipa-gen` proc macro.
- Deriving the document from the handlers prevents the contract and the code
  from drifting apart.

`GET /api/openapi.json` serves the document. There is no Swagger UI in
production. `/metrics`, `/`, `/favicon.ico` and static assets are excluded
because they are operational or frontend routes, not API surface. `/health`,
the redirect `GET /{code}` and every `/api/*` route are documented.

## D3 — Structured error envelope

Every `/api/*` response with a 4xx or 5xx status uses one shape:

```json
{
  "error": {
    "code": "invalid_url",
    "message": "url is not a valid absolute URL",
    "details": null
  }
}
```

`details` is optional and omitted when absent. `code` values are stable,
English, snake_case API surface; adding new codes is backwards compatible,
renaming one is not.

Codes shipped in B1:

| Situation | HTTP | `code` |
| --- | --- | --- |
| Empty URL | 400 | `url_required` |
| URL longer than 2048 characters | 400 | `url_too_long` |
| Unparseable URL | 400 | `invalid_url` |
| Scheme other than http/https | 400 | `invalid_url_scheme` |
| Credentials in the URL | 400 | `url_credentials_not_allowed` |
| URL without a host | 400 | `url_missing_host` |
| Localhost or private destination | 400 | `blocked_host` |
| Alias length outside 3–32 | 400 | `invalid_alias_length` |
| Alias with invalid characters | 400 | `invalid_alias_characters` |
| Reserved alias | 400 | `reserved_alias` |
| Expiration in the past | 400 | `expiration_in_past` |
| Generic bad request | 400 | `invalid_request` |
| Pagination outside its bounds | 400 | `invalid_pagination` |
| Alias already in use | 409 | `alias_taken` |
| Username already taken | 409 | `username_taken` |
| Email already linked to another account | 409 | `email_linked` |
| Unknown or foreign resource | 404 | `not_found` |
| Unsupported method on a known API path | 405 | `method_not_allowed` |
| Expired link | 410 | `link_expired` |
| Rate limit exceeded | 429 | `rate_limited` |
| Missing or invalid session | 401 | `unauthorized` |
| Wrong credentials | 401 | `invalid_credentials` |
| Unexpected failure | 500 | `internal_error` |

Axum extractor rejections are mapped explicitly: malformed JSON, invalid query
parameters and wrong content types return 400 `invalid_request` with the same
envelope. Unknown paths under `/api/*` return 404 `not_found`, and unsupported
methods return 405 `method_not_allowed`, both inside the envelope. A safety-net
middleware wraps any remaining non-JSON error response produced under `/api/*`
(for example 413 payloads) so nothing leaks outside the contract. Useful
headers such as `Allow` and `Retry-After` are preserved.

Codes added while implementing B1, beyond the originally approved list, are
`invalid_request` (400, extractor rejections and unclassified bad input),
`invalid_pagination` (400, pagination outside its bounds; enforced in B1b),
`email_linked` (409, a verified Google identity already belongs to another
account) and `method_not_allowed` (405, unsupported method on a known API
path). Unknown `/api/*` paths reuse `not_found`.

Only `/api/*` uses this envelope. The redirect `GET /{code}` keeps its pre-B1
body, `{ "error": "<message>" }`, including `not_found` (404) and
`link_expired` (410), so scanners never receive the API envelope.

Every `/api/*` response carries an `x-request-id` header. Server errors echo
the same value in `details.request_id` and log it with the internal error, so a
report can be correlated with the logs without exposing the cause to the
client.

This is a breaking change for clients that read `error` as a string. The
embedded HTML frontend is updated in the same commit.

## D4 — Listing envelope

`GET /api/links` returns:

```json
{ "items": [], "total": 0, "limit": 20, "offset": 0 }
```

Defaults: `limit` 20, maximum 100, `offset` 0. Out-of-range values return 400
`invalid_pagination`; values are never silently clamped. Results are ordered
newest first with `id` as a stable tiebreaker. Pagination is implemented in B1b
with a new query and no schema migration.

Filters:

- `q` matches the code or the target URL, case-insensitively, up to 200
  characters. An empty `q` means no filter. `\`, `%` and `_` are escaped and the
  query uses an explicit `ESCAPE`, so they match literally.
- `status` accepts `active` and `expired`. `expired` is derived from
  `expires_at` and never stored. Since B2 there is also `paused`; see D9.

An invalid filter returns 400 `invalid_request`.

The listing uses runtime `sqlx::query` calls, so `.sqlx/` does not change.

The page is cut before joining `link_stats`, and the join states its collation:
`links.code` is `COLLATE "C"` and `link_stats.code` is not, so without it
PostgreSQL cannot use the primary key and scans every counter.

No index was added. `EXPLAIN ANALYZE` on PostgreSQL 17 with 200,000 links and
140,000 counters, typical of five runs with a warm cache:

| Query | `links_owner_created_idx` | Partial index |
| --- | --- | --- |
| 80 links, join without the collation | 10.8 ms | 10.4 ms |
| 80 links, first page | 0.4 ms | 0.3 ms |
| 10,000 links, first page | 0.3 ms | 0.3 ms |
| 10,000 links, `offset` 5000 | 4.0 ms | 3.4 ms |
| 10,000 links, search | 4.2 ms | 3.6 ms |

A partial index on active links saves well under a millisecond, which does not
justify a migration.

Search (`q=abc`) measured separately, five runs each, server-side time:

| Account | Page | Total |
| --- | --- | --- |
| 10,000 links in a table of 200,000 | 6–9 ms | 8–13 ms |
| 200,000 links in one account | 69–72 ms | 68–81 ms |

Search reads every link of the account, so the cost grows with the account and
not with the table. That is acceptable for now; a trigram index (`pg_trgm`) is
the next step if accounts reach that size.

## D5 — Capabilities are honest

`GET /api/capabilities` returns the public base URL, a flat `features` object
and `limits`. A flag becomes `true` only in the commit that implements and
tests the behaviour it describes; it never advertises a planned feature.
`google_login` is computed at runtime from the OAuth configuration, so an
unconfigured deployment reports `false`. It only checks that the three values
are defined; it cannot know whether the redirect URI is registered in Google
Cloud, so `redirect_uri_mismatch` can still happen when the flag is `true`.

B1 ships `password_login`, `link_create`, `alias`, `expiry_date`,
`soft_delete`, `stats_daily` and, since B1b, `list_query` as `true`.
Everything else (dynamic QR, names, statuses, scan limits, rich analytics,
public stats, tags, CSV import, smart routing, abuse reporting) stays `false`.
`limits` reports the constraints the handlers actually enforce: URL length,
alias length, the stats window and, since B1b, the page size and search length.

## D6 — Reserved aliases

Paths owned by the service and the frontend cannot be used as aliases. The
list is case-sensitive and includes `api`, `assets`, `docs`, `favicon.ico`,
`health`, `metrics`, `robots.txt`, plus `app`, `p`, `login`, `register`,
`account`, `config.json`, `manifest.webmanifest` and `index.html`.

Before deploying new reserved aliases, run:

```sql
SELECT code FROM links WHERE code IN ('api','assets','docs','favicon.ico','health','metrics','robots.txt','app','p','login','register','account','config.json','manifest.webmanifest','index.html') ORDER BY code;
```

Generated codes are base62 and cannot collide, but custom aliases could. A
collision stops the deployment: links whose QR codes are already printed are
never renamed.

## D7 — SQLx offline cache is generated, never written by hand

CI compiles with `SQLX_OFFLINE=true` and reads `.sqlx/`. Whenever a `query!`
macro changes, the cache is regenerated with `cargo sqlx prepare --workspace`
against a migrated database and committed. Runtime `sqlx::query` calls do not
need the cache.

## D8 — Phase numbering

| Phase | Scope |
| --- | --- |
| B1 | API contract and listing |
| B2 | Dynamic QR codes |
| B3 | Rich analytics and public stats |
| B4 | Tags, campaigns and CSV import |
| B5 | Smart routing |
| B6 | Abuse reporting and polish |

The contract previously placed smart routing in B4 and abuse reporting in B5.
Campaigns belong to B4 but have no capability flag yet: a flag is defined when
the behaviour is designed.

These phases are separate from the numbered phases (1–6) of the original
backend in `docs/architecture.md` and the README.

## D9 — Editable links

- **One migration per pull request, only with what it uses.** `name`, `status`
  and `updated_at` ship with `PATCH`; `max_scans` ships with the scan limit, not
  before.
- **A `version` column orders cache writes.** It grows inside the `UPDATE`, under
  the row lock, so two edits never share a value. `updated_at` is for people: two
  edits can have timestamps in the opposite order.
- **An edit writes the cache instead of deleting the entry.** After a delete, a
  slow reader could store the old destination again.
- **The listing status is a partition.** An expired link is only `expired`, even
  if it is paused, so the three filters add up to the whole list.
- **The QR and the detail of an expired or paused link stay available** to its
  owner. This replaces the 410 `link_expired` of B1.

## D10 — Scan limit

- **Redis counts, PostgreSQL provides the floor.** The worker updates PostgreSQL
  with a delay, so it cannot enforce a limit alone. One script takes the larger of
  the Redis counter and the total PostgreSQL knew when the link was cached,
  compares it with the limit and adds one. A counter that is missing, or that
  stopped while the link had no limit or an older release was running, needs no
  separate step that could race.
- **It fails open.** A printed code that stops working because of a Redis problem
  is worse than a few extra scans. If PostgreSQL alone already shows that the
  limit was reached, the link stays closed.
- **`limit_reached` comes from PostgreSQL**, so the listing never queries Redis
  per row.
- **Links without a limit make no extra Redis call.**

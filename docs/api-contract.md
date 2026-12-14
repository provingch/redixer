# API contract

Status: B1a. This document describes the HTTP surface served under `/api`.
The OpenAPI document generated from the handlers is the machine-readable
version of the same contract.

The public base URL comes from `PUBLIC_BASE_URL`; clients must never build
links from a hardcoded host. API routes live under `/api`, accept JSON request
bodies with `Content-Type: application/json`, and answer with JSON.

`GET /{code}` is the redirect path, not an API route. It keeps its own
response format and is excluded from the rules below.

## Errors

Every 4xx or 5xx response under `/api/*` uses one shape:

```json
{
  "error": {
    "code": "alias_taken",
    "message": "alias is already in use",
    "details": null
  }
}
```

- `code` is stable, English and snake_case. Adding a code is backwards
  compatible; renaming or removing one is a breaking change.
- `message` is a human-readable sentence. It may change without notice; use
  `code` for programmatic handling.
- `details` is optional and omitted when there is nothing to report. Rate
  limiting includes `retry_after_seconds`; server errors include
  `request_id`.
- Every response under `/api/*`, successful or not, carries an `x-request-id`
  header. On 5xx responses `details.request_id` matches that header, so a
  client report can be correlated with the server log.

### Codes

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
| Malformed JSON, invalid query, wrong content type | 400 | `invalid_request` |
| Pagination outside its bounds | 400 | `invalid_pagination` |
| Alias already in use | 409 | `alias_taken` |
| Username already taken | 409 | `username_taken` |
| Email already linked to another account | 409 | `email_linked` |
| Unknown path or foreign resource | 404 | `not_found` |
| Unsupported method on a known path | 405 | `method_not_allowed` |
| Expired link | 410 | `link_expired` |
| Rate limit exceeded | 429 | `rate_limited` |
| Missing or invalid session | 401 | `unauthorized` |
| Wrong credentials | 401 | `invalid_credentials` |
| Unexpected failure | 500 | `internal_error` |

Notes:

- `invalid_request` also covers payloads rejected before the handler runs
  (for example an unparseable body or the 413 payload limit).
- `invalid_pagination` is enforced once listing pagination ships in B1b; it is
  already reserved by this contract.
- `email_linked` is only produced by the Google sign-in flow, after Google has
  verified the address, and is never returned as JSON: the callback redirects
  with a generic `?auth_error=google` flag. A client that only knows an address
  cannot use it to discover whether that address has an account.
- `invalid_credentials` is identical for an unknown username, a Google-only
  account and a wrong password: 401, same code, same message.

## Listing

`GET /api/links` returns:

```json
{ "items": [], "total": 0, "limit": 20, "offset": 0 }
```

`limit` defaults to 20 and is capped at 100; `offset` defaults to 0. Values
outside their bounds return 400 `invalid_pagination`; they are never silently
clamped. Optional filters are `q` (search) and `status`. Results are ordered
newest first with `id` as a stable tiebreaker. The envelope ships in B1b.

## Capabilities

`GET /api/capabilities` requires no authentication. It only reads
configuration; it never queries PostgreSQL or Redis, so it also answers while
a dependency is down.

```json
{
  "public_base_url": "https://redixer.zapto.org",
  "features": {
    "password_login": true,
    "google_login": false,
    "link_create": true,
    "alias": true,
    "expiry_date": true,
    "soft_delete": true,
    "stats_daily": true,
    "list_query": false,
    "dynamic_qr": false,
    "link_name": false,
    "link_status": false,
    "scan_limit": false,
    "rich_analytics": false,
    "public_stats": false,
    "tags": false,
    "csv_import": false,
    "smart_routing": false,
    "abuse_reporting": false
  },
  "limits": {
    "url_max_length": 2048,
    "alias_min_length": 3,
    "alias_max_length": 32,
    "stats_default_days": 7,
    "stats_max_days": 90
  }
}
```

A flag becomes `true` only in the change that implements and tests the
behaviour it describes; planned work is never advertised. `google_login` is
computed at runtime and stays `false` when the OAuth client id, secret or
redirect URL is missing. `list_query` turns `true` in B1b, with the listing
envelope.

# Deployment runbook

Commands run from the directory that holds `docker-compose.prod.yml` and `.env`.
See the README for the first installation.

```bash
alias dc='docker compose -f docker-compose.prod.yml'
```

## What has been rehearsed

Rehearsed on 2026-12-21 on a development machine, with release images, the real
`docker-compose.prod.yml` and a test database with a handful of links. The release
before editable links (`d16d077`) was updated to the one that adds them, rolled
back, updated again and restored. **Nothing here has been rehearsed in
production**, nor with its data, its reverse proxy or its load.

| Step | Status |
| --- | --- |
| Deploy 1: release notes and alias query | **Not rehearsed** |
| Deploy 2: keep the current image | Rehearsed |
| Deploy 3: back up and list the backup | Rehearsed |
| Deploy 4: `up -d --build`, with a migration | Rehearsed; the build took 6 minutes |
| Deploy 4: `git pull` | **Not rehearsed**; the commit was checked out directly |
| Deploy 5: checks | Rehearsed |
| Roll back: previous image on the newer schema | Rehearsed, including login, create, list, statistics, redirect and delete |
| Roll back: clear the redirect cache | Rehearsed |
| Deploy again after a rollback | Rehearsed |
| Roll back from the scan limit release to the editable links one, and forward | Rehearsed the same day with release images: scans made in between counted towards the limit |
| Restore the backup | Rehearsed on the same server |
| Restore the backup on a new server | **Not rehearsed** |

## Rules for migrations

- One migration per pull request, and only additive ones: new tables, or new
  columns that are nullable or have a default. The previous release must keep
  working, including its inserts, on the new schema.
- Never edit a migration that was already deployed. Both binaries refuse to
  start when a checksum changes.
- Removing or renaming something takes two releases: first stop using it, then
  drop it once no rollback target needs it.

## Deploy

1. **Read the release notes** for checks to run first. New reserved aliases need
   the query in [decision D6](decisions.md#d6--reserved-aliases).
2. **Keep the current image**, because the build overwrites `redixer:latest`:

   ```bash
   docker tag redixer:latest redixer:previous
   ```

3. **Back up the database** and check that the file is readable:

   ```bash
   dc exec -T postgres pg_dump -U redixer -Fc redixer > redixer-before.dump
   dc exec -T postgres pg_restore --list < redixer-before.dump | head
   ```

4. **Update the code and start it.** The API and the worker always run the same
   image. Whichever starts first applies the pending migrations; the other waits.

   ```bash
   git pull --ff-only
   dc up -d --build
   ```

5. **Check it:**

   ```bash
   dc ps
   curl -fsS http://127.0.0.1:8080/health
   dc logs --since 5m api worker | grep -E 'WARN|ERROR'
   ```

   Then create and delete a link from the web panel. If it answers `cross-origin
   request rejected`, the log line of the same name shows the `origin` the
   browser sent, and the `host` and `public_base_url` it was compared with. Set
   `PUBLIC_BASE_URL` to the address people open, including `https`, or make the
   proxy forward it with `proxy_set_header Host $host;`. Either one is enough.

## Roll back

Start the previous image again. The database is not reverted:

```bash
docker tag redixer:previous redixer:latest
dc up -d --no-build
```

Then **clear the redirect cache**. Each cache format has its own entries, so the
older release may still find destinations from before the update:

```bash
dc exec -T redis sh -c "redis-cli --scan --pattern 'redixer:link:*' | xargs -r redis-cli del"
```

This only removes cached redirects, which are read again from PostgreSQL. Never
use `FLUSHALL`: Redis also holds the clicks that were not counted yet and the
counters of the scan limits. Clear the
cache again when you deploy the newer release after a rollback.

An older release ignores what it does not know. **Before editable links, paused
links redirect again** while the older release runs; they are paused again once the
newer one is back. **Before the scan limit, links over their limit redirect
again**, and the scans of that period count towards the limit later.

If the failed release had applied migrations, the older binaries log this
warning on every start and continue:

```text
database was migrated by a newer release; continuing with an older binary
```

They still refuse to start if a known migration was modified or failed halfway,
or if the unknown migration is older than their newest one. Those cases are not
explained by a rollback and need a person to look at them.

**This works only if the image you return to includes the tolerant migrator.**
Older images stop with `migration … was previously applied but is missing`.
Deploy the release that introduced it before any release with a new migration.

## Restore the backup

Only for damaged data: everything written after the backup is lost.

```bash
dc stop api worker
dc exec -T postgres pg_restore -U redixer -d redixer --clean --if-exists --single-transaction < redixer-before.dump
dc start api worker
```

Then clear the redirect cache as in [Roll back](#roll-back): it may hold redirects
that changed after the backup.

The backup also restores the list of applied migrations. If it was made before an
update and the newer release is still installed, that release applies its
migrations again when it starts.

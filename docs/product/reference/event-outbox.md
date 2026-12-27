# Event log

After each successful S3 mutation, the proxy writes a durable object event to the encrypted jobs DB (`deltaglider_jobs.db`). That database sits next to the config DB, uses the same key, and holds the job state of one instance; the config sync never uploads it, because its rows are per instance and grow with the write rate. The outbox is append-first: PUT/COPY/DELETE, successful replication copies, and successful lifecycle deletes and transitions do not send requests to external systems directly. So object operations do not wait for webhook latency or failures.

A client PUT, COPY or DELETE request never waits for the jobs DB. The proxy puts the event in an in-memory queue and answers the request at once. A background writer then writes the queued events to the database in the order in which they arrived, many events in one transaction. The queue holds up to 65,536 appends. When it is full, the next write request waits until the writer makes room, so no event is dropped, and the metric `deltaglider_outbox_queue_full_total` counts each such wait. A graceful shutdown waits until the writer has written the queue. A crash of the process loses the events that are still in the queue. Usually that is the events of the last few milliseconds of writes, because the writer keeps up with the traffic. But when the jobs DB is slower than the write traffic, the queue grows, up to its 65,536 appends, so a crash can lose that many events. The gauge `deltaglider_outbox_queued_events` shows how many events are in the queue now. The objects themselves are not lost: only their events are. Scheduled replication copies such an object at its next run, but a webhook receiver never gets the lost event.

The proxy gives the space of deleted outbox rows back to the disk after each cleanup of the outbox. The outbox lives only in the jobs DB. The config DB of releases 2.2 and 2.3 still had empty outbox tables, and the next release deletes them when it moves the config DB to schema v30. The first start of the release that introduced the space reclaim converted an existing config DB once for this purpose; the log line `converting to incremental auto-vacuum` reports it, together with its duration. The conversion needs free disk space of about the size of the live data in the database.

## Semantics

- Rows are stored in `event_outbox` with status `pending`, `in_progress`, `delivered`, or `failed`. A row that no destination selects is stored as `delivered`, with no post and no entry in `event_deliveries`. The admin API and the Event log show such a row as `not_sent`, and the `delivered` count does not include it.
- The proxy records events only while something reads the outbox: event delivery is enabled with a destination, or replication is enabled with at least one enabled rule, or a replication cursor moved in the last hour (so that a quick re-enable of replication replays the events in between). In a default install neither feature is on, so a write records no event, and the Event log stays empty. The proxy checks this at startup and on every config apply. Events of the writes that happen before you turn on delivery or replication are therefore not recorded; scheduled replication still copies those objects.
- Delivery is disabled by default. While delivery is off, the outbox does not keep events for later. The dispatcher still runs, and on every tick it deletes the rows that no reader needs any more:
  - When replication is enabled, event-driven replication also reads the outbox. The dispatcher deletes a row only after replication has read it, so replication never misses an event. While replication has no active reader (its cursor did not move for an hour), the dispatcher deletes nothing.
  - When replication is disabled, nothing reads the outbox, so the dispatcher deletes every row. A replication consumer that starts later begins at the newest event and never reads older rows.
  - A row that delivery already tried (a pending retry or a failed delivery) is kept while delivery is off, so that an operator who turns delivery off to repair an endpoint can requeue those events afterwards.
  - As a result, turning delivery on sends the rows that are still in the outbox, and then every new event. With replication disabled, the outbox holds no old rows, so delivery sends only the events that occur after that moment, and the Event log stays short or empty while delivery is off.
- When HTTP delivery is enabled, a background dispatcher claims due rows in batches of `batch_size`, posts each row to every destination that selects it, and marks it delivered only after all those destinations return 2xx. A row that no destination selects is marked delivered with no post.
- On every tick, the dispatcher keeps claiming batches for as long as the last batch was full, more than half of its rows were delivered, and less than one `tick_interval` has passed since the tick began. So a tick delivers far more than one batch when many events wait. A batch in which half or more of the rows failed ends the tick: the failed rows wait for their retry time, and the dispatcher does not post to a failing endpoint again at once.
- When no destination is a Slack destination, the dispatcher posts up to 8 rows of a batch at the same time. The posts for rows of one object (the same bucket and key) run one after the other, in the order of the events. When one destination is a Slack destination, the dispatcher posts one row at a time, in the order in which it claimed the rows, because Slack limits the rate of messages to a channel and the messages then arrive in order.
- At the end of a tick, the dispatcher prunes delivered and failed rows. It repeats each prune until a round removes fewer than `prune_batch` rows, so the pruning keeps up with a tick that delivered many rows.
- The dispatcher stores the result of each destination in the `event_deliveries` table (outbox row id, endpoint id, status, attempts, last error). The endpoint id is a hash of the destination name, so the table never holds a URL token, and a rotated URL or token keeps the state of the destination. A renamed destination is a new endpoint. When two destinations post to the same receiver (the same URL, or the same Slack channel), the dispatcher sends one post for the event, as the first of them. A failing destination does not stop the posts to the other destinations. A retry, and a requeue, post only to the destinations that have not yet returned 2xx. The row's `last_error` joins the errors of the destinations that failed in the last attempt. When you add a destination, the retries of an unfinished row also post to it.
- The dispatcher writes the result of a whole batch (the result of each destination and the new status of each row) in one database transaction after it has sent the batch. If the process stops after the posts and before that transaction, the rows stay `in_progress`, and after `stale_claim_after` the dispatcher sends the whole batch again to every destination.
- Delivery is at-least-once. Webhook receivers must be idempotent, typically by deduplicating on `event.id`. The dispatcher saves the results of a whole batch in one transaction, so when the proxy stops in the middle of a batch, it posts the batch again to the webhook destinations after the stale claim. A Slack message has no idempotency key, so the dispatcher saves each successful Slack post right after it succeeds, and a stop in the middle of a batch does not send a Slack message twice. The `event.id` of a row stays the same on every retry. The proxy stores the outbox in a database that does not wait for the disk after every commit. Before the dispatcher posts a batch, it saves the claim of that batch with a commit that waits for the disk, and that commit also makes every earlier row durable. So after a power loss or a kernel panic, no event that already left the host is missing, and no later event gets its `event.id`. What a power loss can still lose is a row that the proxy added shortly before and that no post has left for yet (that event is lost), and the last settle of a finished batch (that batch is posted again). Each instance numbers the rows of its own outbox, and the payload does not name the instance. So when several instances send to one receiver, two different events can carry the same `event.id`, and the receiver must not deduplicate on `event.id` alone across instances.
- Several destinations are fan-out, not independent subscriptions: one outbox row counts as delivered only when every destination that selects it accepts it. A destination that already accepted the event does not receive it again on a retry.
- Failed attempts use exponential backoff. After `max_attempts`, the row becomes permanently `failed` until an operator requeues it.
- A permanent error does not retry. When every failed target of a row failed because of the configuration (the outbound-URL policy refuses the URL, the URL or a header is invalid, or no destination is configured), the row becomes `failed` after its first attempt, because a retry would fail the same way. The error text of such a row starts with `[permanent]`.
- Webhook URLs must use `https://` and must not point at a private, loopback or cloud-metadata address. Set `allow_local: true` to allow `http://` and private or loopback addresses, for example for a receiver on the same host or network. Cloud-metadata, container-credential and link-local addresses are refused even then. A config apply that adds a URL that the policy refuses is itself refused, with an error that names the field, such as `event_delivery.destinations[audit].url`, and the reason. The error does not show the URL, because a URL can hold a token. A refused URL that the config already held before the apply (an older version accepted it) only produces a warning, so the proxy still starts.
- Requeue does not create a new event. It changes only `failed` rows back to `pending`, clears claim/error fields, sets `attempts` back to 0, and makes the row due immediately. So the row gets `max_attempts` tries again. The attempts of each destination stay in `event_deliveries`.
- A dispatcher can reclaim a stale `in_progress` claim, so a crashed dispatcher does not block rows forever.
- The dispatcher prunes delivered rows after `delivered_retention` and caps them at `delivered_max_rows`. Retention pruning does not delete pending and in-progress rows. The dispatcher deletes a failed row 24 hours after the row failed, or after `delivered_retention` when that is longer. The age of the event itself does not matter, so an old event that fails again after a requeue stays for the full time. Failed rows are deleted only while delivery is on, and only after event-driven replication has read them.
- A destination with `enabled: false` gets no event. The proxy does not keep events for it: an event that only this destination selects counts as delivered, and a retry or a requeue of such an event also ends as delivered without a post. When every destination is off, delivery is inactive, and the rules above for delivery that is off apply.
- The delivery settings and the outbox belong to one proxy instance. Each instance sends the events of the writes that it served, with the `event_delivery` settings of its own configuration file. The config sync does not copy these settings, so give every instance the same settings.
- Default healthy-state DB bound is: all non-delivered rows plus at most 10,000 delivered rows. If delivery is broken, pending/failed rows can exceed that until delivery is fixed, rows are requeued, or the DB is cleared.

## YAML grammar

```yaml
# validate
advanced:
  event_delivery:
    enabled: true
    destinations:
      - name: audit
        type: webhook
        url: "https://events.example.com/deltaglider"
        headers:
          authorization: "Bearer redacted-token"
          x-dgp-env: "prod"
        events: [ObjectCreated, ObjectDeleted]   # empty = every kind
        select:                                  # empty = every object
          bucket: releases
          include: ["firmware/**"]
    allow_local: false          # true: allow http:// and private addresses
    tick_interval: "10s"
    batch_size: 50
    request_timeout: "5s"
    max_attempts: 8
    retry_base: "5s"
    retry_max: "5m"
    stale_claim_after: "60s"
    delivered_retention: "24h"
    delivered_max_rows: 10000
    prune_batch: 100
```

The default is inert: `enabled: false`. The proxy treats `enabled: true` without a destination as inactive, and it shows a config warning. The [configuration reference](configuration.md#event-delivery) lists every field of a destination. A destination never gets an event for a folder marker or for a file that the proxy keeps for itself (`reference.bin`, `*.delta`, and every file below `.dg/` or `.deltaglider/`).

## Test event

`POST /_/api/admin/event-delivery/test` sends one test event to one saved destination, and the answer says whether the receiver accepted it. The request names the destination and cannot contain a URL, so a stored token only goes to the receiver that it was saved for. The test also works while the destination or the delivery is off, so you can check a receiver before real events go to it. The test ignores the `events` and `select` filters of the destination. It writes nothing to the outbox, and it does not change the delivery state.

A webhook gets the normal envelope with an event of the kind `DeliveryTest`. The `id` is a negative number that is different for each test, so a receiver that ignores repeated ids still takes every test. The `bucket` and the `key` are empty, and `payload` is `{"test": true, "destination": "<name>"}`. No object event has this kind, so a receiver that selects events by `kind` ignores the test. A Slack destination gets a short test message.

## Webhook payload

Event kinds are `ObjectCreated`, `ObjectDeleted`, `ObjectCopied`, `ReplicationObjectCopied`, `LifecycleExpired`, and `LifecycleTransitioned`.

Each POST body is JSON:

```json
{
  "schema": "deltaglider.event.v2",
  "event": {
    "id": 123,
    "kind": "ObjectCreated",
    "bucket": "releases",
    "key": "firmware/widget-3000/fw-2.4.1.tar",
    "source": "s3_api",
    "occurred_at": 1777900000,
    "payload": {}
  }
}
```

The `event` object has exactly these fields:

- `id` is the id of the event in the outbox. A crash can post an event twice, so a receiver should ignore an id that it already processed.
- `kind` is the event kind, from the list above.
- `bucket` and `key` name the object that the event is about.
- `source` names what made the event, for example `s3_api` for a client request.
- `occurred_at` is the time of the event, in Unix seconds.
- `payload` holds the facts of the kind, for example the size, the storage type and the ETag of an upload. The event of a copy or a lifecycle transition is about the object at the destination, and its payload does not name the source object. A destination selects events by `bucket` and `key` only, so a receiver never learns the name of an object outside its selection. The proxy removes every payload field whose name starts with `source_` or `destination_`. The outbox API and the Event log page show these fields to an administrator.

The body does not hold the delivery state of the event (its status, its attempts, its claim or its last error). The delivery state describes every destination of the event, so the proxy never sends it to a receiver. The outbox API and the Event log page show the delivery state.

## Slack format

A destination with `type: slack` delivers a Slack message instead of the raw `{schema,event}` envelope. Delivery uses no OAuth. It is outbound HTTPS with a pasted credential, in one of two modes:

- **Incoming Webhook mode**: `url` is a `https://hooks.slack.com/services/…` URL. Slack binds each URL to one channel. `username` and `icon_emoji` are optional sender overrides.
- **Bot-token mode**: `bot_token` is an `xoxb-…` token (it needs the `chat:write` and `chat:write.public` scopes), and `channel` (a channel id or `#name`) names the channel. Such a destination has no `url`. To post to several channels, write one destination for each channel, each with its own selector.

The bot token, the `url` of every destination and every webhook header value are secrets. A webhook URL is a secret too, because its path, its query or its user part can hold a token. The export and the admin GUI mask them as `__redacted__`, and an unchanged round-trip keeps the saved value. The proxy puts a saved value back by the destination name and the field, so you can reorder, add and remove destinations freely. A config write that leaves a mask for which no value is saved (for example under a new or renamed destination) is refused with a message that names the destination and the field. The proxy also puts a saved value back only into the same receiver. The saved destination of the same name must have the same `type` and the same `url` (or the `url` stays masked too). When one of these changes, the write is refused with a message that names the masked field and the reason, so that a saved secret never goes to a new address without an admin who types it again. A mask under a name that two destinations share, in the write or in the saved config, is refused, because the proxy cannot know which saved value to put back. A write that changes the destination list and leaves two destinations with the same name is refused too. A write that does not change the list, for example a write to another section, still goes through when the running config holds such a pair. The Slack Web API returns HTTP 200 even on failure, so delivery checks the JSON `ok` field and retries on `{"ok": false}` (for example `channel_not_found`).

Each message is Block Kit (a header, an object section and a context line with the size, the storage strategy and the time) plus a plain `text` fallback.

```yaml
# fragment
    destinations:
      - name: releases-ci
        type: slack
        channel: "C_CI"
        bot_token: "xoxb-redacted"
        events: [ObjectCreated]
        select:
          bucket: releases
          include: ["firmware/**"]
      - name: db-archive-ops
        type: slack
        channel: "C_OPS"
        bot_token: "xoxb-redacted"
        select:
          bucket: db-archive
```

The same fields are editable in the admin GUI at **Integrations → Event delivery**, including a live message preview.

## Admin API

All routes are session-gated.

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/_/api/admin/event-outbox?limit=50&offset=0&sort=occurred_at&order=desc` | Paged outbox rows plus status counts. |
| `GET` | `/_/api/admin/event-outbox?status=failed&limit=50&offset=0` | Paged rows for one status (`pending`, `in_progress`, `delivered`, `failed`, `not_sent`). |
| `POST` | `/_/api/admin/event-outbox/:id/requeue` | Requeue one `failed` row. Returns `409` if the row is not currently failed. |
| `POST` | `/_/api/admin/event-outbox/requeue` | Requeue failed rows by id: `{ "ids": [123, 124] }`. Non-failed ids are ignored. |
| `POST` | `/_/api/admin/event-outbox/purge-failed` | Delete the failed rows that no replication consumer still needs: `{ "purged": N }`. Returns `409` when a failed row is above the cursor of event-driven replication, because replication may still read it. Requeue such rows, or wait until replication passes them. |

`limit` defaults to 50 and is clamped to 500. Sort fields are `id`, `occurred_at`, `created_at`, `next_attempt_at`, `delivered_at`, `attempts`, `status`, `kind`, `bucket`, and `key`; `order` is `asc` or `desc`. The list response carries `rows`, per-status `counts`, `total`, the echoed paging/sort parameters, and the `delivery_enabled` / `delivery_active` flags. `delivery_state` is `disabled`, `no-endpoint`, `active` or `failing`. It is `failing` when delivery is active but the newest delivery attempt on this instance failed, and then `last_delivery_error` holds that attempt's error (with URLs redacted). The instance keeps this state in memory, so after a restart it shows `active` until the next attempt. `needs_allow_local` lists, by name, the destinations whose URL text the outbound-URL policy refuses when `allow_local` is off. The list comes from the text of the URL only. The proxy does not resolve a host name for it, so a name that resolves to a private address is not in the list. The section GET masks every URL, so this list is how the admin UI knows which destinations still need the setting.

Each row also carries `deliveries`: the per-target delivery state from the `event_deliveries` table. Each entry has `endpoint_id`, `label`, `status` (`delivered` or `failed`), `attempts`, `last_error`, and `updated_at`. The `label` names the type and the name of the destination (for example `webhook audit` or `slack db-archive-ops`). It holds no part of the URL, not even the host, because the URL of a destination is a secret. Each `last_error` starts with the same label, and the proxy replaces every URL in an error with `<url>`. The label is `null` when the destination is no longer in the config. The list is empty until the dispatcher attempts a destination, and it stays empty for an event that no destination selects. The status of such an event is `not_sent`. The Event log page shows the same data: the status cell counts the destinations that accepted the event, and you can expand a row to see each destination.

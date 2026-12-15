# How to send events to webhooks and Slack

This guide shows you how to deliver object events (created, deleted, copied, replicated, expired) to an HTTP webhook or a Slack channel. Delivery uses the durable event outbox, so the S3 write path never waits for your endpoint. The [event log reference](../reference/event-outbox.md) describes the semantics.

## 1. Configure a webhook destination

Each receiver of events is one **destination**. A webhook destination posts the `{schema, event}` JSON envelope to one URL. In the admin UI:

1. In the sidebar, open **Integrations → Event delivery** (`/_/admin/integrations/event-delivery`).
2. Turn on **Enable delivery**. If the receiver runs on the same host or in the same private network, also turn on **Allow local receivers**.

   ![The Event delivery page with delivery off; callout 2 marks the Enable delivery switch, and no destination is configured yet.](/_/screenshots/events-enable.webp)

3. Under **Destinations**, click **Add destination**. Type a name for the destination, for example `events`, and keep the type **Webhook**.
4. Type the URL of your receiver into **URL**, for example `https://events.acme.example/deltaglider`.
5. Under **Headers**, click **Add header**, and type the header name and its value, for example `Authorization` and `Bearer YOUR-TOKEN`. The value is stored encrypted and shown masked.

   ![A webhook destination named events holds a URL and an Authorization header; callout 3 marks the name, callout 4 marks the URL, and callout 5 marks the header.](/_/screenshots/events-endpoint.webp)

6. Click **Review & apply** in the bar at the bottom of the page. Check the diff in the dialog, and then click **Apply and Persist**.

   ![The review dialog shows the event_delivery change with the new destination and its masked header; the arrow points at Apply and Persist.](/_/screenshots/events-apply.webp)

To send the events to more receivers, add one destination for each receiver. A row counts as delivered only when **every** destination that selects the event returns 2xx. The proxy records the result of each destination separately. When one destination fails, the proxy still posts to the other destinations, and a retry posts only to the destinations that have not yet returned 2xx, so the healthy destinations do not receive the event twice. The proxy knows a destination by its name. So when you rotate a token in the URL or in a header, the destination keeps its state. The admin UI and the export hide the URL and the header values of a saved destination. When you change the URL, type the header values again in the same save, because the proxy does not send saved values to a new address. When you rename a destination, the proxy treats it as a new receiver. The full payload schema and the tuning knobs (`tick_interval`, `batch_size`, `max_attempts`, retention) are in the [reference](../reference/event-outbox.md#yaml-grammar). In the admin UI, the knobs are under **Delivery tuning**.

The URLs must use `https://`, and they must not point at a private, loopback or cloud-metadata address. The proxy refuses a config apply that adds such a URL, because every delivery to it would fail. **Allow local receivers** (`allow_local: true`) allows `http://` and private addresses for the webhook URLs, but the proxy still refuses cloud-metadata addresses.

Delivery is at-least-once, so make the receiver idempotent, typically by deduplicating on `event.id`.

### The same change in YAML

The steps above write this configuration into the `advanced` section of `deltaglider_proxy.yaml` ([why the UI and the file hold the same configuration](../explanation/two-ways-to-configure.md)):

```yaml
# validate
advanced:
  event_delivery:
    enabled: true
    destinations:
      - name: events
        type: webhook
        url: "https://events.acme.example/deltaglider"
        headers:
          Authorization: "Bearer YOUR-TOKEN"
```

Each receiver is one entry of `destinations`, with a unique `name`. Keep the token out of the file with a `${env:NAME}` reference, for example `Authorization: "Bearer ${env:EVENTS_TOKEN}"`. Add `allow_local: true` next to `enabled` for a receiver on a private address.

After you edit the file, restart the proxy, or apply the file to the running proxy with `POST /_/api/admin/config/apply` or with `deltaglider_proxy config apply deltaglider_proxy.yaml --server https://s3.acme.example`. Delivery reads its settings on every tick, so no restart is needed.

## 2. Filter what gets sent

A destination gets every event kind of every object, until you narrow it. Each destination has its own filter:

- **Which events** lists the event kinds (`ObjectCreated`, `ObjectDeleted`, `ObjectCopied`, `ReplicationObjectCopied`, `LifecycleExpired`, `LifecycleTransitioned`). With no kind checked, the destination gets every kind.
- **Bucket** and **Prefix** limit the destination to one bucket and to the keys that start with the prefix.
- **Include** and **Exclude** take globs, one for each line. A glob matches the whole key from the bucket root, `*` also matches `/`, and an exclude wins over an include. These are the same filters that replication and lifecycle rules use, and the page shows how many objects of the bucket each glob matches.

![The Which events and Which objects fields of a destination; the box marks the event kinds, the bucket, the prefix and the include and exclude globs.](/_/screenshots/events-select.webp)

The proxy never sends an event for a folder marker or for a file that the proxy keeps for itself, such as a file below `.dg/` or `.deltaglider/`.

In YAML, the filter of a destination is `events` and `select` (`bucket`, `prefix`, `include`, `exclude`). The recap at the end of section 3 shows them.

## 3. Slack instead of raw JSON

A Slack destination posts formatted messages. It uses no OAuth: you paste a credential. So it works even when the proxy runs at a private address, because delivery is outbound HTTPS only. There are two ways to connect.

**To post to the one channel of an Incoming Webhook**, in Slack, create an app, enable *Incoming Webhooks*, pick a channel, and copy the `https://hooks.slack.com/services/…` URL. Then, in the admin UI:

1. On **Integrations → Event delivery**, turn on **Enable delivery**, click **Add destination**, type a name, and select **Slack** in **Type**.
2. In **How to connect**, keep **Incoming Webhook**.
3. Paste the URL into **Incoming Webhook URL**.

   ![A Slack destination with an Incoming Webhook; callout 1 marks Slack in Type, callout 2 marks How to connect, and callout 3 marks the Incoming Webhook URL.](/_/screenshots/events-slack-webhook.webp)

4. Click **Review & apply**, and then click **Apply and Persist**.

**To post to a channel that you name**, use a bot token. In Slack, create an app, add the `chat:write` and `chat:write.public` scopes, install it to the workspace, and copy the `xoxb-…` token. Then, in the admin UI:

1. On **Integrations → Event delivery**, turn on **Enable delivery**, click **Add destination**, type a name, and select **Slack** in **Type**.
2. In **How to connect**, select **Bot token**.
3. Paste the token into **Bot token**, and type the channel into **Channel**, for example `#ops`.

   ![A Slack destination with a bot token; callout 1 marks Bot token in How to connect, callout 2 marks the Bot token field, and callout 3 marks the Channel field.](/_/screenshots/events-slack-bot.webp)

4. To send some buckets or prefixes to another channel, add one more destination with the same token, the other channel, and a filter (section 2).
5. Click **Review & apply**, and then click **Apply and Persist**.

Each Slack destination shows a preview of the message that lands in the channel. The proxy masks the Incoming Webhook URL and the bot token on export and in the GUI, and an unchanged round-trip preserves the real values.

### The same change in YAML

The Incoming Webhook steps and the filters of section 2 write this configuration into the `advanced` section of `deltaglider_proxy.yaml` ([why the UI and the file hold the same configuration](../explanation/two-ways-to-configure.md)):

```yaml
# validate
advanced:
  event_delivery:
    enabled: true
    destinations:
      - name: releases-chat
        type: slack
        url: "https://hooks.slack.com/services/T000/B000/XXXX"
        events: [ObjectCreated, ObjectDeleted]
        select:
          include: ["firmware/**"]
          exclude: ["**/*.tmp"]
```

The bot token steps, with a second destination for one bucket, write this configuration instead:

```yaml
# validate
advanced:
  event_delivery:
    enabled: true
    destinations:
      - name: ops
        type: slack
        channel: "#ops"
        bot_token: "xoxb-0000-0000-example"
        events: [ObjectCreated]
      - name: releases-ci
        type: slack
        channel: "C_CI"
        bot_token: "xoxb-0000-0000-example"
        events: [ObjectCreated]
        select:
          bucket: releases
          include: ["firmware/**"]
```

Keep the bot token out of the file with a `${env:NAME}` reference. Apply the file in the same way as in section 1.

## 4. Test a delivery

First, send a test event to the destination that you saved. The test works while **Enable delivery** is off, and also while the destination itself is off, so you can check the receiver before real events go to it:

1. On **Integrations → Event delivery**, click **Send test event** in the card of the destination. The button uses the saved settings, so apply your edits first.
2. The page shows whether the receiver accepted the event, or the error. Check your receiver logs or the Slack channel. A webhook gets an event of the kind `DeliveryTest` that names no object ([test event](../reference/event-outbox.md#test-event)).

The admin API does the same:

```bash
curl -b cookies -X POST https://s3.acme.example/_/api/admin/event-delivery/test \
  -H 'Content-Type: application/json' -d '{"destination": "events"}'
```

Then check a real event from end to end:

1. Apply the config, then upload something:

   ```bash
   aws --endpoint-url https://s3.acme.example s3 cp probe.txt s3://releases/probe.txt
   ```

2. Within one `tick_interval` (10s default) the dispatcher claims the row and posts it to each destination that selects it. Check your receiver logs or the Slack channel.
3. Check the status of the row in the event log at **Integrations → Event log** (`/_/admin/integrations/event-outbox`), or with the admin API:

   ```bash
   curl -b cookies "https://s3.acme.example/_/api/admin/event-outbox?limit=10"
   ```

To stop the events to one receiver, turn off **Enabled** in the card of the destination (`enabled: false` in YAML). The other destinations continue. The proxy does not keep events for a destination that is off, so the destination never gets the events of that time.

When you run several proxy instances, each instance uses the `event_delivery` settings of its own configuration file and sends the events of the writes that it served. Give every instance the same settings, and test each instance.

## 5. Retries and requeue

Failed attempts retry with exponential backoff. After `max_attempts` (default 8), a row becomes permanently `failed` until you requeue it. Fix the endpoint first, and then requeue the row:

```bash
# one row
curl -b cookies -X POST https://s3.acme.example/_/api/admin/event-outbox/123/requeue
# several
curl -b cookies -X POST https://s3.acme.example/_/api/admin/event-outbox/requeue \
  -H 'Content-Type: application/json' -d '{"ids": [123, 124]}'
```

A row whose error cannot go away on a retry fails at once, after one attempt: for example, when the outbound-URL policy refuses the URL, or when a header value is invalid. Its error text starts with `[permanent]`. The Event delivery page shows the delivery state **Failing**, with the last error, when the newest delivery attempt failed.

Requeue does not create a new event. It changes `failed` back to `pending`, makes the row due immediately, and gives the row a full set of `max_attempts` tries again.

The admin UI does the same on the Event log page:

1. In the sidebar, open **Integrations → Event log** (`/_/admin/integrations/event-outbox`).
2. Optionally, select **Failed** in the status list, so that the table shows only the failed rows.
3. Click **Requeue** in the row. To requeue every failed row that the page of the table shows, click **Requeue failed**.

   ![The Event log lists an event whose delivery failed; the arrow points at the Requeue button of that row.](/_/screenshots/events-log-requeue.webp)

Slack's Web API returns HTTP 200 even on failure. The dispatcher therefore checks the JSON `ok` field and retries on `{"ok": false}` (for example `channel_not_found`), so a Slack misconfiguration shows up as retries and not as silent drops. When an event goes to several destinations, the proxy records the result of each destination separately. A retry posts only to the destinations that failed, so a channel that already shows the message does not get it twice.

## 6. Monitor the event log

The outbox list response carries per-status counts (`pending`, `in_progress`, `delivered`, `failed`). A growing `pending` count means that the dispatcher cannot keep up or that the endpoint is down. A non-zero `failed` count means that rows wait for your action. Watch the counts on the Event log page, poll the endpoint above from your monitoring, and see the [metrics reference](../reference/metrics.md) for the Prometheus side. The proxy prunes delivered rows automatically. It deletes a failed row 24 hours after the row failed, so requeue a failed row before that. It never prunes pending rows while delivery is on.

## Verify

1. A fresh PUT produces an `ObjectCreated` row that reaches `delivered` within seconds.
2. Your receiver (or Slack channel) shows the event, with the expected filtering applied.
3. The `failed` count is zero. If it is not zero, fix the endpoint and requeue the rows to drain it.

## Related

- [Event log reference](../reference/event-outbox.md): payload schema, all delivery knobs, admin API.
- [Jobs and durability](../explanation/jobs-and-durability.md): why delivery uses a durable outbox instead of blocking the write path.
- [How to replicate a bucket to another backend](replicate-a-bucket.md): the other consumer of the same outbox.
- [How to expire and archive objects](expire-and-archive-objects.md): the lifecycle events you will see.
- [Metrics reference](../reference/metrics.md): alerting on delivery health.

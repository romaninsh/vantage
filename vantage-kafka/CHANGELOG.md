# Changelog

## 0.2.1 — 2026-12-29
- Fix: `watch()` acknowledges a message only when the stream's consumer takes it. It used to read and acknowledge ahead, so messages still buffered when the stream was dropped were acknowledged but never delivered.

## 0.2.0 — 2026-12-26
- A column can be a `duration`. Consumed text in any accepted form (`2h45m`, `PT2H45M`, `02:45:00`) arrives as a duration, and conditions compare by length. A number, or text that can't be read, is an error naming the column.
- A duration used as a message key or header is sent as plain ISO text, `PT2H45M`.

## 0.1.0 — 2026-12-07
- Kafka 4 topics as Vista tables over kafkit-client (pure Rust, pinned to 0.1.9). `Kafka::new(url, group)` takes `kafka://host:port` (several brokers comma-separated) and connects on first use. `KafkaVistaFactory` builds a table from a spec with a `kafka: { topic }` block; it has `Insert` and `Subscribe` and nothing else, and refuses relations and `expr`, `lazy` or `nested_path` columns.
- Insert produces one message: the declared columns as a JSON object, with `key` (or the insert's id) and `headers` as the message's own. A record missing a declared column, naming one that isn't declared, or setting `partition`, `offset`, `timestamp` or `payload` is refused before anything is sent. The id is `<topic>/<partition>/<offset>`.
- A consumed message is a row: each declared column read from the JSON object (missing ones null), the whole object as `payload`, and `key`, `partition`, `offset`, `timestamp` and `headers` (`BUILT_IN_COLUMNS`). A message that isn't a JSON object comes back as the reason instead.
- `Topic::subscribe(consumer, options)` reads through share group `<group>.<consumer>`, set to read from the earliest offset first. Each `Delivery` is held until its `Ack` says `ack`, `release` or `reject`; dropped unanswered it is released. Up to `max_in_flight` are held at once. `DEFAULT_DELIVERY_LIMIT` is the broker's default delivery limit (5).
- `watch()` tails the topic through share group `<group>.watch` (`WATCH_CONSUMER`), acking as it goes, as `Inserted` changes that meet the table's conditions. Conditions take any declared or built-in column and dotted paths into one, evaluated in memory.
- `event_key(id, row)`: a message's event id, for a workflow's `dedup:`.
- Tests run against `docker-compose.yml` (Kafka 4.2, port 19092, `group.share.delivery.count.limit` 6) when `VANTAGE_KAFKA_TESTS=1`.

# Changelog

## 2.6.0 — 2026-12-29

- A row a live source pushes into an ordered view that loads windows takes its place among the loaded rows without the windows being read again, when that place can be told from memory. A view read at the top of a log tail no longer sends one query per line. A row whose place can't be told, such as one above a scrolled-away window or past a gap, still reads the windows again.
- Rows that pushes move more than a page past every open view's viewport leave the view's loaded rows, and are read again when a view scrolls to them. A view of a tail read at the top no longer grows one line at a time; the Dio's cache still keeps every row it hears.
- `LensBuilder::share_hubs(&other)` builds a lens whose Dios exchange changes with `other`'s Dios over the same table. A narrowed live Dio on it, built while `other`'s live Dio over the whole table is up, follows that feed instead of subscribing itself, so per-user views can share one feed. Each lens keeps its rows in its own cache, and each Dio judges what it hears by its own conditions.
- `Dio::lens()` gives the lens a Dio was built on.

## 2.5.1 — 2026-12-27

- Fix: rows that fail to load no longer look as if they were still loading. A view whose viewport misses rows because their window, list page or whole copy failed reads `LoadState::Failed` and `ViewState::Failed`. It keeps the rows it holds and still scrolls. `subscribe_view_stats` signals the failure; `subscribe` doesn't, since no row moved. Declaring the viewport again, or a refresh, asks for the rows once more. Before, the view read as loaded with those rows missing.
- If you treat `LoadState::Failed` as "no rows", check `ViewStats::reachable`: above 0, the view still has rows to show.
- The message of such a failure is a fixed sentence with the source's numeric status, if it has one. The error itself, which may hold a query or an address, only goes to the log.
- Fix: when the first load of a changed query fails, the previous query's rows no longer stay on screen as if they answered it.

## 2.5.0 — 2026-12-26

- `Sum`, `Avg`, `Min` and `Max` over a duration column give durations. When a value can't be read, the aggregate gives the reason.
- Filters on a duration column compare by length, on augmented columns too, and refuse a value that isn't a duration. Text compared with an augmented column whose type isn't known is refused.
- A write or an import stores a duration in one form, whichever it was given in, and refuses one that can't be read.
- `Dio::apply_change` refuses a row with an unreadable duration, naming the column and the id. When a followed source pushes such a row, the set is read again, with growing pauses, and later changes still arrive.
- An aggregate's `where` that compares a duration column with something else gives the reason. It gave 0.
- `GroupReducer::columns_in` tells a grouped view the types of its totals, so a summed duration is a `duration` column. It has a default; implement it if your reducer's totals depend on the source's columns.
- After a successful save, a field sent as the text of a record id takes the stored link, so it follows upstream changes again.
- Fix: a row with a null in a column is outside a set narrowed by `<`, `<=`, `>` or `>=` on that column, as in the databases. Such a row could stay in a list after a pushed change. A write through a Lens writer that would leave the null there is now refused as a conflict.
- Fix: ordering groups whose keys mix dates and text can no longer panic. A group with no key comes last.

## 2.4.0 — 2026-12-26

- `DioBuilder::row_shape(key)` names the definition a Dio's rows are read by. Give each its own when several definitions of one stored table (different columns, computed values or narrowing) share a hub. A row or a delete reported by a Dio of another shape is re-read through this Dio's own master. Before, the reported row was stored as it came, so a list lost its own computed columns or showed rows outside its definition, and a row that left one definition was removed from the others. Each shape has its own live subscription. Dios that set no shape exchange rows as before.
- Fix: a Dio re-reading a row another Dio reported no longer undoes an edit saved through it while the read was running.
- Fix: refreshing an augmented Dio no longer undoes an edit saved while the refresh was listing the master.
- Several rows to re-read at once over a source without `Window` cost one re-read of the set instead of a `get` each, which on many of these sources lists the whole set.
- Fix: a paged view no longer loads one row per query because a view with a smaller page opened first. Views of one query share their rows, and the shared rows kept the page size of the view that built them. Beside a one-row view, a ten-row view over a source that states no total read its page row by row, on open and on every refresh. The rows now page by the largest page size of the views that have joined them.

## 2.3.2 — 2026-12-20

- Fix: a record view opened by id with `load_on_miss` no longer stays blank when its row reaches the cache while it opens. A page load writes rows without an event, so a row that landed between the open's two cache checks left the view `NotFound` for good. The open now reads that row and shows it. A cached row outside the Dio's conditions still opens `NotFound`.

## 2.3.1 — 2026-12-17

- Fix: views opening together on one table open in linear time. Each view attaching to shared rows re-pulled the block of every view already on them, and registering a view walked every live view, so 8000 views took 4.2 s to open and 40,000 (a server's listeners connecting at once) timed out. A view attaching now re-pulls only its own block, and the live-view list is pruned only when it fills up. 8000 views open in 0.14 s.
- Fix: a view's waiting viewport request is taken off the queue in constant time, not by shifting every request behind it. With tens of thousands of views queued at once, a server whose listeners reconnected in waves kept one core busy for minutes after they had all left.
- A change to shared rows works out the loaded block once for each distinct viewport, not once per view: thousands of views on the same rows cost one block per change.

## 2.3.0 — 2026-12-15

- Fix: an empty page after rows never loaded no longer sets the total. A viewport past the end of a paged view whose source states no total (row 200,000 of 100,580) reported the position asked for as the exact total. Such a page now counts the view's query at the master, once, and takes the count as the exact total, at most the position asked for. If the master can't count, a page past the known total leaves the total as it was, and a page inside it ends the set where it starts, as before. An empty page right after a loaded row, or at 0, still ends the set.
- `ViewStats::reachable`: how far a consumer may offer to scroll. 0 until the first page lands, then the total; while the total is unknown, the rows loaded (or, on an `augment:` table, listed) plus one page. A whole copy reaches its rows; a view with `limit` or `tail` stays inside its cap.
- An `augment:` table's view reports the total its source states with a list page as an exact total while it is still listing, and its `LoadState` is `Partial` until it has listed that many. Before, the total stayed unknown until the list reached the end.
- On an `augment:` table, `set_viewport` lists forward until the range is covered, and lists one page when the range starts past `ViewStats::reachable`. Callers no longer pick between `set_viewport` and `request_load_more`. A newer viewport doesn't cancel a running list page: it continues from where that page ends. `titles_only` views list too.
- Fix: `request_load_more` no longer cancels a viewport. On a windowed source it replaced or superseded the view's pending viewport, so a jump followed by a load-more never loaded the rows it asked for.
- A paged view whose source states no total counts its query at the master in the background after its first full page, and takes the answer as the exact total. The first page doesn't wait for it. A short page, a stated total or a `limit` sends no count. A count of a query that has since changed is dropped, and so is one below rows a window already served. A change counts again, at most one count at a time, and re-reads of one change share a count. A count that fails leaves the total unknown and isn't tried again for 60 s. `augment:` list pages are counted the same way.
- A view keeps its count across a change of order, and counts itself after a change of search or filters. The reload of the new query reads the rows a grid shows, often less than a page and often far down the set, so the new rows were never counted: the grid stayed at "of 111+", and a view re-sorted after its count showed its loaded rows as the whole set. A new order now keeps the total, counted or not, since the set is the same, and keeps a count that landed. A new search or filters drops the old total. Rows with no landed count (a new set, or a new order made before the count came back) read at least a page on their first load from the top, or are counted when that load reads further down and doesn't end the set. A set that fits in its first page is still never counted.
- A re-read of counted rows that finds nothing changed counts again at most every 30 s, not on every poll. One that finds a row or the total changed counts again as before, and so does one that follows a change the source announced for one row (a live follow, a write through the Dio, `apply_change`), even when that row lies past the rows read: a delete at row 90,000 under a grid showing row 50,000 moves the total at once. A whole-set re-read (a refresh, an invalidation, a bulk push) waits for the 30 s gap when it finds nothing changed. A failed count's 60 s back-off holds across a change of order.
- Fix: a paged view opened over a warm cache no longer shows a row at another row's place. The cache seats its rows in the order they arrived, and a far window's rows arrive after rows they don't follow, so rows from the middle of the set were seated right after the first page and stayed there. Only the slots the opening re-pull reads again are seated; the rest load at their own places when asked for.
- `ViewStats::fetching`: rows this view asked for with `set_viewport` aren't here yet and their load is queued or running. True as soon as `set_viewport` returns. A refresh, a count or detail hydration of rows already held doesn't set it.

## 2.2.7 — 2026-12-12

- Fix: an empty viewport no longer answers a paged view. A grid that closes, or one that mounts over a view with no rows yet, declares rows `0..0`; when that coalesced with the view's opening fetch, the fetch read no rows and the view settled as an empty set (a page reloaded twice in a row showed "0 rows" over a full table until something scrolled it). A re-pull of an empty viewport, and any request while the view has no answer, reads the first page.
- Fix: a refresh that finds the same rows and the same total no longer moves a paged view's generation. A forced re-pull always moved it, so a page polling its source every two seconds redrew its grid every two seconds. The generation still moves when a row or the total changed, and on a view's first answer.
- Fix: a refresh of a view over an empty table finds the rows the table gained. Its viewport is empty, so the refresh re-pulled nothing.
- Fix: the redb cache lists rows in the order they first arrived, as the memory cache does, not by id as text (1, 10, 2). A paged view opened over a warm cache showed its rows in the text order of their ids, then moved to the source's order when its fetch landed. Rows cached before this are listed after the numbered ones, whole-number ids in number order, until they are written again.
- Fix: a paged view opened over a warm cache drops the cached rows it opened with when its order, filters or search change before the source has confirmed them, and reads as loading until the new query's first window lands. A page that opens a view and then sets its sort painted the cached rows first, and kept them below the first window afterwards. Rows the source has delivered still stay on screen while a new query loads.

## 2.2.6 — 2026-12-04

- Fix: a patch of a row the cache doesn't hold (a paged Dio, a REST `PATCH`, a script's `table(..).patch(..)`) stages over the master's whole row, so readers of the cache see the full record with its id while the write is in flight, not only the patched fields.

## 2.2.5 — 2026-12-04

- Fix: a table scenery whose viewport is longer than a page fetches every uncached row of it, not only the first page. Since 2.2.3, an API collection whose window outgrew a page waited for its rows' deadline: vantage-server's 30 opens of a 5000-row table took 15.6 s, now 1.3 s.

## 2.2.4 — 2026-12-03

- A Dio's cache never holds binary cells (columns of `ColumnFamily::Binary`): rows read from the master by id are stripped before they are cached or announced, and every cache write drops them. A record view and a facade `get` read a row's binary columns from the master for that row and don't store them. A list, a window and a grid leave them out. Requires vantage-vista 3.5.0.
- A hub fact or re-check that leaves a cached row unchanged still announces it when the master has binary columns: the bytes may have changed, and a record view re-reads them.
- A write through a set narrowed by a condition on a binary column is refused (unsupported): the held row has no bytes to judge, and an absent cell would read as NULL.

## 2.2.3 — 2026-12-03

- B6: a Dio whose views page their windows skips the refresher's `max_age` check at build and at open. Each view's opening window fetch is the fresh load, so one open no longer reads the same window twice.

## 2.2.2 — 2026-11-28

- A write refused because it falls outside a Dio's set carries the context `outside_set` with the table's name, whichever rule refuses it (the residual query or a literal condition). Kinds and messages are unchanged.

## 2.2.1 — 2026-11-26

- Requires vantage-table 6.0.0. No code change.

## 2.2.0 — 2026-11-22

- A view shows an insert the backend only accepted as `RowStatus::Unconfirmed` instead of
  `Fresh`, so a grid or form can mark it queued. The next read that finds the row makes it
  `Fresh`. `RowStatusSummary::unconfirmed` and `ViewStats::unconfirmed` count such rows.
- A record view reports such a row as `RecordStatus::Unconfirmed`, so a form can say "Queued".

## 2.1.0 — 2026-11-22

- A flash's `FlashOutcome` carries `confirmation: Confirmation` (`Applied`, `Created`, `Existed`,
  `Accepted`), taken from the master's `Inserted`. A Lens writer reports one with
  `FlashOutcome::with_confirmation`. A Dio's `TableShell::insert` now passes `Existed` and
  `Accepted` through instead of always answering `Created`.
- An insert the master reports `Existed` caches the stored row as the master holds it and
  publishes that row, not the flash's values.
- An `Accepted` insert is cached as `CacheStatus::Unconfirmed` and not published. The next read
  confirms it, or drops it when the master doesn't list it. A failed write over such a row puts
  it back still unconfirmed.
- Writes to the master run under `Priority::Essential`, so the transports retry `Unavailable`
  failures. `Tuning::write_deadline` (default 180 s, `with_write_deadline`) bounds each write:
  past it the flash fails `Unavailable`, rolls back and reports the error. Each Dio has its own
  write worker, so a stuck datasource doesn't hold up writes to another.
  `without_write_deadline` removes the limit; a test on paused tokio time whose writes wait on
  another runtime needs it, because the paused clock jumps to the deadline.
- An import that stops at a row keeps the error's `Unavailable` kind.

## 2.0.0 — 2026-11-22

- **Breaking:** a Dio's `TableShell::insert` returns `(String, Inserted<CborValue>)`. It is
  `Existed` with the cached row when the Dio already holds the id, and `Created` otherwise. The
  master's own outcome isn't passed through yet, so a master `Accepted` or `Existed` still
  reports `Created`. Callers use `.into_record()`.
- A master write that fails `Unavailable` stays `Unavailable` after the Dio wraps it.
- Requires vantage-core 1.4.0, vantage-dataset 2.0.0, vantage-table 5.0.0, vantage-vista 3.0.0.

## 1.8.0 — 2026-11-20

- Fix: after a write through a Dio settles, the cache, its confirmed copy and the write's
  return value hold the row the master reports storing, for insert, replace, upsert and patch.
  Before, they kept the caller's fields, so a value the master converted (a date given as text,
  stored as `Tag(1004)`) read back from the cache as given. Fields only the cache holds
  (augmented values) are kept. A patch returns the whole stored row, as `patch_value` says.

## 1.7.1 — 2026-11-16

- Requires vantage-table 4.0.0.

## 1.7.0 — 2026-11-14

- Multi-column order through a Dio. A facade Vista takes `add_order`, and the tie-breakers
  (`VistaQuery::then_by`) travel with the order everywhere it goes: offered to the master, handed
  back in the residual when the master refuses any part of it, sorted locally, kept by a derived
  Dio, and shown in previews. An order with an augmented column anywhere in it stays with
  diorama as a whole. A derived aggregate's Vista takes `add_order` too. A table scenery's own
  sort (`set_order`, the header click) is still one column, and a scenery that inherits the
  Dio's order takes only its first column. Requires vantage-vista 2.11.0.

## 1.6.1 — 2026-11-13

- Fix (VAN-451): a paged sugared view kept its sugar columns out of the rows its window loads
  bound. The commit of a chunk now sweetens the rows it bound, and the "unchanged row" check
  ignores sugar columns so a refresh does not count every row as dirty. A row the sugar failed
  on is still bound again by a refresh, so the sugar retries it.

## 1.6.0 — 2026-11-11

- `DioBuilder::retry_subscribe()` (use with `live()`): a Dio whose first subscribe fails no
  longer fails the build. The error is logged and the Dio enters the existing resubscribe loop
  (0.2 s doubling to 30 s, re-reading the set on success). A table feed still claims the feed, so
  narrowed followers recover with it. Not part of `DioKey` and not inherited by derived Dios.
- The live follower compares pushed rows against `master.comparable_query()`, so a filter on a
  typed column (a record link, a date) keeps its row through a live update instead of dropping it
  because the operand was still text.
- The clauses diorama evaluates itself are compared the same way: a Dio's residual, a facade's
  clauses its master refused, and a table view's filters over the cache. A Dio's facade forwards
  `comparable_condition` to its master, so a Dio over another Dio's facade compares as the
  backend does too. Before, `due = "2026-12-10"` there matched no row holding a datetime.
- A write wrapper keeps `ErrorKind::InvalidValue` instead of flattening it.
- An explicit `refresh()` that lands while a row's detail fetch is still running re-probes that
  row. Before, the in-flight fetch recorded its "no detail record" after the refresh had cleared
  the answers, and the row stayed unprobed until the next explicit refresh.
- Requires vantage-vista 2.10.0 and vantage-core 1.3.0.

## 1.5.2 — 2026-11-10

- The SQL test backend moves to sqlx 0.9 and vantage-sql 0.11. No API or behaviour change.

## 1.5.1 — 2026-11-07

- A paged view drops rows the master lost with no change to say so (a script's transactional
  `DELETE`, a delete made while the live follow was disconnected). A forced re-pull from the
  first row that reads the whole set (by its stated total, or a short page) deletes every cached
  row it didn't list, except one with a flash in flight, and announces each as a removal. The
  view's own slots past the set's end already went with the total.
- A paged view opened over a warm cache re-pulls every seeded row (up to ten pages), not only the
  first page, and the grid's first viewport no longer narrows that re-pull.
- A view that opens onto rows another view already loaded re-pulls their windows in the
  background on its first viewport, instead of fetching nothing.
- A live follow that reconnects, and a lagged follow or view, already re-pull their windows; that
  re-pull now drops the vanished rows too.
- A window longer than the view's page (the warm re-pull, a refresh) is fetched one page per
  request. A source that caps its responses (a REST server serving at most 100 rows) and states no
  total used to answer the long window short, which read as the end of the set: the re-pull then
  dropped every cached row past the cap and cut the view there. A source that states its total
  and still answers short is asked again from the first row it didn't send, until it reaches the
  total or sends nothing, so the re-pull reads the whole window and drops the rows it lost.
- Views attaching to the same rows within 2 s share one background re-pull of each loaded block,
  instead of each re-reading it. A view attaching to another block in that time still re-pulls
  its own.

## 1.5.0 — 2026-11-01

- Requires vantage-vista 2.8.0.
- `WriteCapabilities.can_delete_all`: `can_delete` unless a rule denies `DeleteAll`. A `Clear`,
  narrowed or not, and the facade's `delete_all` need it; with it denied they are refused
  `Forbidden` before anything is staged, while single deletes still land.
- The Dio facade advertises `DeleteAll` when `can_delete_all`.

## 1.4.0 — 2026-11-01

- Requires vantage-core 1.2.0 and vantage-vista 2.7.0.
- `Dio::flash` refuses a write the master's denials name (`Forbidden`) or the Dio's write
  capabilities don't grant (unsupported) before staging it, so a refused write leaves no
  `WritePending` and no `WriteReverted` behind. An upsert needs `Insert` as well as `Update`, and
  so does a replace of a row neither the cache nor the master holds.
- A Lens writer no longer lifts a capability the master denies: `write_capabilities()` leaves it
  off.
- A patch of a denied column is refused; a replace or upsert keeps its stored value on both the
  writer and the master route, so neither sees the caller's value.
- The Dio facade carries the master's denials in its metadata.
- A master's `Forbidden` or `Unsupported` refusal keeps its kind through the write worker.

## 1.3.1 — 2026-10-25

- A test whose assertions another test already makes is dropped. No API or behaviour change.

## 1.3.0 — 2026-10-25

- Requires vantage-vista 2.2.0 and vantage-table 3.1.0.
- `IdStrategy::Generated` mints a new servo's id when it opens, from the master's declared
  `IdGenerator` (a UUIDv7 when none is declared). A retried create reuses it, as with
  `IdStrategy::Uuid`, which keeps minting UUIDv7s whatever the table declares. If the generator
  fails at open, the servo stays unbound and its first flash mints again; if that fails too, the
  flash fails with the generator's error and nothing is written. The Dio facade (`Dio::cached`)
  carries the master's generator.

## 1.2.0 — 2026-10-18

- Requires vantage-table 3.0.0.
- A view served from the cache now shows rows another view's window brings in. A paged view's
  window load writes its rows straight into the Dio's shared cache and announces only
  `RangeLoaded`, and a hub recheck that then finds the cached row equal announces nothing, so a
  sorted view over the same Dio never showed the new row. A single-pass view that doesn't serve
  windows now reseeds from the cache on `RangeLoaded`.
- Dios over one table on one Lens see each other's settled changes. A Dio derived for client 7
  used to keep listing an invoice its parent had moved to client 8, because each Dio has its own
  cache table and bus. Now a confirmed flash, an `apply_change`, a reconcile's diff and a live
  follow's pushed changes reach every other Dio over the table, and each judges them against its
  own query: a row that leaves its set leaves its views and its cache, one that enters shows up,
  and one inside it repaints. A row that only left a narrowed Dio's set is re-checked by the
  others through their own masters, never deleted. A Dio with no peer sees exactly the events it
  did before.
- One live subscription per table. The first `live()` Dio over the whole table becomes its feed;
  a narrowed live Dio built while the feed is up subscribes to nothing and follows the feed.
- `DioBuilder::hub(key)` joins the Dios given the same key, instead of those whose master has the
  same driver and name (the default). A layer that renames vistas per session passes the backend
  table here. The key is also part of the cache table's name (`name?query#key`), so Dios with
  different keys never share cached rows. A `#` in a vista name or query value is now
  percent-encoded in cache table names.
- `DioBuilder::recheck_facts()` re-reads every reported row through the Dio's own master instead
  of judging it, for a master narrowed by a rule its `query()` doesn't show (a table hook's).
  Reports for one id that arrive together cost one read. It keeps nothing apart by itself.
- A per-session rule must be applied as a `Vista` condition, or each session's vista named apart
  or given its own `hub` key. Otherwise two sessions' Dios share one cache table, and one session
  can list the other's rows: Dios are told apart only by vista name, recorded query and hub key.
- Known limit: facts carry no version, so two Dios writing one row at the same moment may reach a
  third in either order. The next refresh settles it.
- Writes carry the caller's `WriteContext`. `Dio::flash` takes the context in scope when the flash
  has none, and the write worker runs the write inside it, so the master table's hooks and a Lens
  writer see who made the change. `ChangeFlash::with_context` sets one explicitly and
  `ChangeFlash::context` reads it. A `clear` run as one delete per row passes its context to each.

## 1.0.0 — 2026-10-15

The 2.0 rework of the Lens and Dio layer, which needs the upgrade notes below and the migration
guide. It first went out as 0.15.0 on 2026-10-14, a minor bump; a change this size should have been
a major one, so 1.0.0 is its proper version. 1.0.0 adds no API change over 0.15.0. Its tests moved to
the blackbox suite under `tests/` and its comments were cleaned up.

### Breaking changes

- `Dio::with_condition_eq` and the mutating `Dio::with_order` are removed. A Dio is immutable;
  `dio.derive()` builds a narrowed one (`with_condition`, `with_order`, `with_search`,
  `with_query`, then `build().await`).
- `Dio::with_query` is removed; use `dio.derive().with_query(&q).build().await`.
- `Dio::augment(resolver, ..)` is `DioBuilder::augment(augmentations)`. `Detail::Catalog(name)` is
  `Detail::Resolved { resolver, name }`, so the resolver travels with the detail, and
  `Augmentation::augment_row` takes no resolver.
- `Dio::reload` is removed; build a new Dio.
- Cache tables are named by the Dio's query: `name`, or `name?key`, with `%`, `?` and control
  characters percent-encoded. `make_dio_as` names and `get_ref`'s `-via-` tables are gone.
- `Dio::watch` is crate-private; `DioBuilder::live()` starts the follow at build.
- `Dio::vista()` is `Dio::cached()`.
- `Dio::cache()` is gone: callbacks write through `LoaderCx::cache()` / `LoaderCx::reconcile`,
  and reads go through `dio.cached()`.
- `Dio::cache_table_name()` is `dio.diagnostics().await?.cache_table` (`diagnostics` feature).
- An id-less insert is `flash(ChangeFlash::insert_new(record))` and runs through the Lens writer;
  the new id is `FlashOutcome::id`.
- Facade (`cached()`) writes await `Dio::flash`: they return once confirmed, or with the error
  once rolled back. Writes on one Dio run one at a time, in order.
- `fetch_window_ordered` and `fetch_window_ordered_counted` are
  `Dio::fetch(window, &query) -> Fetched { page, refused }`.
- `flash_insert`, `flash_patch`, `flash_replace`, `flash_delete` and `flash_returning_id` are one
  `Dio::flash(ChangeFlash) -> FlashOutcome`; build a patch with `ChangeFlash::partial(id, fields)`.
- `handle_event`, `patched`, `removed`, `notify_record_changed`, `notify_dataset_changed`,
  `notify_seeded`, `reconcile_value` and `reconcile_values` are replaced by `apply_change` and
  `reconcile(snapshot)`.
- `dio.record_scenery(id)` returns a builder: `.sugar(s)`, `.seed(row)`, `.load_on_miss()`, then
  `.open().await`. `record_scenery_sugared` and `record_scenery_with` are removed.
- `RecordStatus::Stale`, `RowStatus::{Stale, Loading, NotFound}`, `ValueStatus::Stale` and
  `EnrichedRecord.dirty_fields` are removed; the status enums and `EnrichedRecord` are
  `#[non_exhaustive]`. `RecordStatus::Loading` and `Incomplete` are now produced.
- `request_refresh` on table, record and value sceneries is `refresh_source`.
- `live_table_scenery_count` is removed (read `diagnostics().await?.sceneries`);
  `take_write_worker_handle` is behind the `test-util` feature.
- `Dio::master_aggregate`, `Diorama`, `composition`, `HotTier`, `dio::refresh` and `DioError`
  are removed.
- `Lens::make_dio` and `make_dio_as` are `lens.dio(vista).build().await`; `build()` fails on a
  vista without an id column.
- The Lens hooks `on_start`, `on_start_blocking`, `on_load_chunk`, `on_refresh`, `refresh_every`
  and `on_flash` become `Loader::eager`/`Loader::paged`, `Refresher` and `writer`. Each callback
  takes an owned `LoaderCx`.
- `on_event`, `on_list_page`, `on_load_detail`, `total_provider`, `cache_ttl`, `LensDefaults` and
  `Lens::defaults()` are removed: a paged loader reports its total with `ChunkSink::set_total`, `cache_ttl` is
  `Refresher::max_age`, and two-pass is declared through augmentation.
- `cache_source`, `cache_at` and `cache_in_memory` are `cache(Cache::backend(..))`,
  `cache(Cache::redb(path))` and `cache(Cache::memory())`.
- `Lens::new()` and `LensBuilder::new()` are `Lens::builder()`.
- `LensBuildError` is gone: `build()` returns `vantage_core::Result<Arc<Lens>>`, and each refusal
  names its `setting`.
- `refresh_on_open`, `viewport_debounce`, `augment_workers` and `write_queue_capacity` move to
  `Tuning::default().with_*(..)`, set through `tuning(..)`.
- `LensBuilder::debug_datasource` is behind the `diagnostics` feature.
- `ChunkQuery` and `QueryDescriptor` are `vantage_vista::VistaQuery`.
- `SortDir` is `vantage_vista::SortDirection`.
- `OpCondition` is `vantage_vista::Condition`.
- Builder `where_eq` and `where_op` are one `filter(Condition)`; `exclusive()` is gone (every open
  is its own view); `initial_range` is gone (the first viewport is `0..page_size`).
- `SceneryDiagnostic::refcount` is `shared_by`.
- Builder `sort(col, SortDir)` is `order(col, SortDirection)`.
- `terms_supported(&[OpCondition])` is `filters_supported(&[Condition])`.
- `count_where` takes `Vec<Condition>`.
- `CappedScenery` (and ui-diorama's `open_tail`) is the builder's `limit(n)` and `tail(n)`.
- `set_sort` is `set_order(Option<(col, dir)>)`; `set_filters(pairs)` and `set_filter_terms` are
  one `set_filters(Vec<Condition>)`; `filter_terms()` is `view_stats().filters`.
- `set_viewport(range)` plus `set_shown_range(Option<range>)` is `set_viewport(loaded, shown)`;
  an empty `shown` means nothing is on screen.
- `TableScenery::is_loading()` is `load_state() == LoadState::Loading`.
- `TableScenery::demanded_columns` left the trait.
- Every `TableScenery` method is required (no default bodies); `row_by_id` is new.
- Value scenery builder methods (`aggregate`, `count`, `count_where`, `sum`, `max`, `min`,
  `custom`), the core `Aggregate`, `CustomAggregate`, `CustomAggregateFuture` and
  `boxed_custom_aggregate` are replaced by `dio.value_scenery(impl Aggregation)`.
- `LensCallbacks`, `SceneryChunkTarget`, `ChunkWrite`, `ChunkRow`, `FlushReport`, the
  `Dio*Callback` aliases, the `boxed_*` helpers and `DioShell` are crate-private.
- `debug`, `stats`, `DebugTap`, `ProcessStats`, `process_stats`, `Dio::debug_tap`,
  `Dio::diagnostics`, `DioDiagnostics` and `SceneryDiagnostic` are behind the `diagnostics`
  feature. `debug::{dur, bytes, pct}` are crate-private.
- Rhai record and servo `save()` are `flash()`; a rejected servo write throws "flash failed: …".
- `rhai::{cbor_to_dynamic, dynamic_to_cbor, record_to_map}` are `vantage_vista::rhai::…`.
- `Activity`, `ActivitySignal`, `LensBuilder::activity_signal` and `standby_refresh_every` are
  removed.
- The master row hint `get_vista_value_with_row` is gone; `Fetch::Custom` closures take
  `(Vista, Record)`, the narrowed detail and the listed row.
- The prelude is `Aggregation`, `ChangeEvent`, `ChangeFlash`, `Dio`, `Lens`, `RecordScenery`,
  `Servo`, `TableScenery` and `ValueScenery`. Import `Cache`, `Loader`, `LoaderCx`,
  `Augmentation` and the rest from the crate root; the prelude's `VistaCatalog` is gone (use
  `vantage_vista::Catalog`).
- The `augment`, `dio`, `lens`, `ops`, `scenery` and `servo` modules are private; their items are
  at the crate root. The root `VistaCapabilities` re-export is gone (use `vantage_vista::`).
- vantage-diorama-aggregate is folded in: its vocabulary is `vantage_diorama::aggregate`, and the
  crate and its prelude are gone.
- `AggregateLens`, `AggregateLensBuilder` and `AggregateLens::{at, in_memory, with_backend, value,
  retain, close, derive}` are replaced by `dio.aggregate(agg)` and `dio.value_scenery(agg)`.
- `derive_value` is `dio.aggregate(AsRows::new(alias, agg))`; `CountWhere` is
  `Where::new(conditions, Count::rows())`.
- `Sum::new`, `Avg::new`, `Min::new`, `Max::new` and `Distinct::new` are `::of`.
- `Aggregation::compute(rows)` is `compute(rows, schema)` with a required `reads()`;
  `GroupReducer` gains `reads()` and the schema on `reduce`, and the `Reduce` closure takes
  `&VistaMetadata`.
- `AggregateValue` and its cache persistence are removed: a reopen recomputes from the source's
  cache.
- `AggregateLensBuilder::debounce` is `Tuning::with_aggregate_debounce` on the source's Lens.
- `AggregationCatalog::group_by` returns `GroupBy<GroupReduction>`.
- `DerivedDio` is gone: the returned `Dio` is the handle.
- `AggregateOutput` is sealed. Aggregate logs use the `vantage_diorama::aggregate` target.
- Aggregates of one source are named `<source>#aggregate` in the debug tap and diagnostics.
- `Where` converts an operand by its column's declared type and compares an untyped column as
  given; a tagged cell no longer matches a text operand. `Conditions::{matches, narrow}` take the
  schema.
- A derived `GroupBy` key column takes the source key column's type.
- `LoadState::Failed(LoadFailure)` names the failed `Clause` (`Filter(column)`, `Order(column)`,
  `Search`); `LoadState` is not `Copy`, and `ViewState::derive` takes `&LoadState`.
- `LoadState`, `ImportOutcome`, `DioDiagnostics`, `SceneryDiagnostic`, `Fetched`, `Tuning` and
  the view-stats types are `#[non_exhaustive]`. Matches on `CacheStatus`, `ChangeEvent`, `Clause`,
  `Detail`, `DioEvent`, `Fetch`, `FlashKind`, `IdStrategy`, `ServoStatus` and `Source` need a `_`
  arm.
- `Augmentation`, `MergeRule` and `AggregationSpec` are built through `Augmentation::new`,
  `MergeRule::lift` / `lift_all` and `AggregationSpec::new`.
- `ChangeFlash::new` is private; use the kind constructors.
- `LoaderCx::id_column()` is removed; use `cx.master().id_column()`.
- `Dio::master()` returns `&Vista`.
- Custom `CacheBackend` and `CacheTable` implement every method, including the new
  `meta_refreshed_at` and `meta_copied_at` pairs; `clear` forgets both.
- `diagnostics()` returns a `Result`.
- The Lens writer returns `Result<FlashOutcome>`, and reports the id of an id-less insert
  (`FlashOutcome::applied().with_id(id)`).
- A paged loader receives the view's whole `VistaQuery`. An `or_eager` start runs only for a
  master without `Window`. A paged view whose query leaves a clause the master refuses is served
  from a whole copy made through `or_eager`, or fails.
- Writes are confined to the Dio's query: a record outside the set is `Conflict`, a patch of a row
  the set doesn't hold is `NotFound`. Under a writer, a `Clear` becomes one `Delete` per row.
- A confirmed write publishes `RecordInserted`, `RecordRemoved` or `RecordChanged` by
  membership.
- `DioEvent::RefreshFailed { error }` reports a failed live re-read.
- Identical table opens no longer return the same `Arc`: each open is its own view.

### Other changes

- Table sceneries are owned views over a shared row index: identical opens share one set of rows,
  and each view keeps its own query, viewport and cap. Changing one view's query re-points only
  that view (copy-on-write); the other views keep their rows.
- Table scenery builder options `filter(Condition)`, `search`, `order`, `limit(n)` and `tail(n)`.
  On the handle: `set_filters(Vec<Condition>)`, `set_order(Option<(col, dir)>)`,
  `set_viewport(loaded, shown)`, `row_by_id` and `refresh_source`.
- `load_on_miss()` on the record builder reads the master on a cache miss, and caches the row
  only when the Dio admits it.
- The Lens hands back the live Dio when one with the same cache identity, augmentations and
  `live` setting is held.
- `Lens::builder()` takes `Cache`, `Loader`, `Refresher`, `writer` and `Tuning`.
- `Dio::residual()` and `Dio::id_column()`.
- Every residual clause is evaluated over a complete set or fails loudly.
- A condition or order on a dotted path under an augmented column stays local instead of reaching
  the master.
- The facade advertises `Search` and `FilterOps`, and reads keep only rows the Dio's residual
  admits.
- `Dio::reconcile` and `LoaderCx::reconcile` take a full set and skip rows with a write in flight.
- A rollback of stacked flashes restores the last confirmed row.
- `Refresher::max_age` stamps each refresh and schedules a background refresh of a stale cache.
  It works without `every`: it then checks staleness at build and at open and starts no timer.
- A lagged or invalidated live follow re-reads its set, retrying a failed re-read with backoff.
- `Dio::refresh()` without a refresher re-reads the way the set was loaded.
- Sorted single-pass rows held whole update in place on a live insert, patch or delete, with no
  reseed. A two-pass listing reads a whole cached copy, and a confirmed insert or delete splices
  the index.
- Eager and two-pass views evaluate their query with vista's evaluator.
- `search_supported` is true for a paged view with an eager fallback.
- `DioDiagnostics` gains `cache_table` and `live`.
- New `diagnostics` and `test-util` features.

Migration guide: https://vantage-ui.com/book/migration-2.0.html

## 0.14.3 — 2026-10-11

- `TableScenery::count_where(terms)`: pushed-down count with replacement filter terms.
- `TableScenery::terms_supported(terms)`: whether the view can apply every filter term.
- Local terms and sort read a datetime (`Tag(0, rfc3339)`) as its text, so it compares with text dates.

## 0.14.2 — 2026-10-11

- A `Dio::watch` stream ends when its Dio drops, also during back-off and resubscribe.
- No fetch past a total proven by a short page.

## 0.14.1 — 2026-10-07

- `scenery/table/state.rs` split into focused modules.

## 0.14.0 — 2026-10-05

- Fixed: `delete_all` on a narrowed `Dio::vista()` emptied the whole master. It now deletes only
  the rows the narrowed handle reads, one `Delete` flash each.
- The Dio facade advertises `can_confine_writes`.
- **Breaking:** `Dio::vista()` by-id writes honour the facade's narrowing: delete of a missing row or
  one outside the narrowing is `Ok` (was `NotFound`); patch outside it is `NotFound`; insert of an
  existing id returns the stored row, an id outside the narrowing is `Conflict`; inserts fill the
  narrowing's equality conditions.
- A retried `Insert` flash lands on the master's idempotent insert: no `WriteFailed`.

## 0.13.8 — 2026-10-04

- Doc links fixed.
- A paged view drops rows past an exact total, so cached rows the source no longer has stop
  counting as loaded.

## 0.13.7 — 2026-10-04

- Error messages carry context fields instead of formatted text.
- `TableScenery::view_stats` / `subscribe_view_stats`: a `ViewStats` snapshot (total, loaded,
  showing, order, search, filters, live state) and `ViewStats::count_text` for the default count.
- A total restored from the cache reports as an estimate until the source restates it.
- `TableScenery::set_shown_range`: `ViewStats::showing` follows it, not `set_viewport`.
- `ViewStats::showing_len`.
- Row status counts are kept as rows change, so publishing `ViewStats` no longer scans the rows.

## 0.13.6 — 2026-10-04

- Test and doc: `DioShell` patch/delete reads the master only on a cache miss.

## 0.13.5 — 2026-10-03

- Doc links fixed so the crate documents with warnings denied.

## 0.13.4 — 2026-10-03

- **Breaking:** `FlashKind::Upsert` and `ChangeFlash::upsert`; `DioShell` implements
  `upsert_vista_value`.
- `DioShell` patch and delete of a missing row fail with `ErrorKind::NotFound`.
- `DioShell::insert_vista_return_id_value` writes to the master and seeds the cache, so a
  Dio Vista inserts without an id.
- **Breaking:** `rhai::dynamic_to_cbor` is vantage-vista's, taking the `Dynamic` by value.
- Depends on `vantage-core` 1.0.0, `vantage-types` 1.0.0, `vantage-dataset` 1.0.0,
  `vantage-table` 1.0.0, `vantage-vista` 1.0.0, `vantage-rhai` 1.0.0, `vantage-vista-factory` 0.6.3.

## 0.13.3 — 2026-09-29

- `DioShell` implements `watch_vista`: a Dio built over another Dio's facade
  follows it live, rows entering or leaving the filter included.

## 0.13.2 — 2026-09-27

- `TableSceneryBuilder::sugar(Sugar)` and `Dio::record_scenery_sugared`:
  rows are read through an async function that adds computed columns. The
  columns are merged on read and stripped on write; they never reach the
  cache.

## 0.13.1 — 2026-09-16

- A failed `Background` chunk load logs at debug instead of error; the next
  refresh retries it. `Essential` loads still log at error.

## 0.13.0 — 2026-09-16

- `SceneryChunkTarget` is breaking, hence the minor bump: `write_chunk_row`
  returns `ChunkWrite::{Bound { previous }, Skipped}` instead of `bool`, and
  `unbind_chunk_rows(&[usize])` is now
  `restore_chunk_rows(&[(usize, Option<Arc<EnrichedRecord>>)])`.
- A cancelled or failed chunk load restores the rows it bound to the records
  they held, instead of deleting the slots. Cancellation can only happen
  before the page is committed to the cache: the loader runs the lens
  callback as a cancellable phase and the commit as an uncancellable one.
- The table loader declares who is waiting: `set_viewport`,
  `request_load_more`, `set_search`, `set_filter_terms`, the re-order on an
  orderable master, a cold on-open fetch and the open-blocking
  `total_provider` call run under `vantage_core::Priority::Essential`; the
  refresh poll, a warm on-open re-pull, two-pass detail hydration and the
  horizon probe run under `Background`. HTTP transports pick their retry
  policy from it.
- Coalescing keeps `Essential`: a viewport absorbed with a refresh inside the
  debounce runs as the wait, not as the poll.
- A viewport request for a different range cancels the in-flight chunk load;
  an identical range is absorbed; an identical range with `force_load` runs
  after the current load.
- A cancelled load clears its in-flight marker, so the next request for that
  range is not skipped.
- `scenery/table/loader.rs` split into `loader/{mod,range,guards,dispatch,commit,telemetry}.rs`.

## 0.12.6 — 2026-09-08

- `TableScenery::set_filter_terms(Vec<OpCondition>)` / `filter_terms()` — a
  runtime `column <op> value` set, replacing eq-only `set_filters` where more
  is needed. Mechanics follow `set_search`: a paged scenery carries the terms
  in `ChunkQuery` and the master pushes down what it can take (equality
  always, richer operators when it advertises `can_filter_operators`),
  dropping the rest with a warning rather than evaluating them over one
  window; an eager scenery applies them over its complete cache; a two-pass
  one folds them into `reseed_filtered`. The scenery holds the list, so a
  chip strip or a persisted store reads one source.
- `ChunkQuery` gains `filters`. Constructed by name in one place, but the
  struct is public — a lens building it literally needs the new field.
- `ui_filters` are applied on the eager path too. `local_refine()` is false
  without augmentation or a detail loader, so a single-pass table took
  `set_filters` and narrowed nothing.
- `OpCondition::key_fragment` is public, for a consumer keying its own state
  off the term set.

## 0.12.5 — 2026-09-05

- `ServoVocab` registers the servo surface (`form.field`, `form.save()`) as
  a `vantage-rhai` `Vocab`; `register_servo_onto` stays as a shim.
- The CBOR ↔ `Dynamic` converters are vista's: `cbor_to_dynamic` and
  `record_to_map` are re-exported, and `dynamic_to_cbor` keeps only the
  chrono-instant case before delegating. The `rhai` feature pulls
  `vantage-vista/rhai` accordingly.

## 0.12.4 — 2026-08-29

- `Dio::import_values(records, progress)` — bulk import that takes the
  master's native path when it advertises `can_import` (one write, one
  `DatasetChanged`) and otherwise falls back to per-record optimistic
  `flash_insert`s. The fallback stops at the first failure naming the row
  and id — an import never half-lands silently — and `progress(done,
  total)` ticks per landed record for UIs to surface.
- New `rhai` feature: `Servo` as a first-class Rhai type
  (`rhai::register_servo_onto`), the same treatment vantage-vista's
  `rhai` feature gives queries — `get`/`set`/`dirty`/`error`/`status`/
  `rejection`/`revert`, and `save()` running the flash via `block_on`
  under the established spawn_blocking posture, returning the settled id.
- `import_values` returns the number of records actually inserted: on the
  per-record path an id the master already holds is skipped (drivers'
  inserts are idempotent, so the write alone can't tell), and `progress`
  ticks per **completed row**, skipped ones included, so a progress bar
  tracks the walk through the set rather than the write count. A re-run
  of the same set reports zero inserted.
- `rhai::dynamic_to_cbor` maps a chrono instant to the standard CBOR
  datetime (tag 0, RFC 3339) — a host's `now()` lands as a datetime.
- A failed default write now says why in its message (`write failed:
  <driver error>`) instead of a bare "default write failed" with the cause
  buried in a detail field nothing rendered — the string is what a form
  footer or a wizard error line shows the user.

## 0.12.3 — 2026-08-16

- `DioShell` implements `preview_query`. A facade read hits the local cache, so
  the query worth seeing is the master's — and specifically the **planned**
  master, carrying whatever `plan` pushed down. Only the clauses the master
  refused appear under `facade`, since those are the ones actually answered over
  cached rows. The split is the point: the same condition is a server-side
  filter against one driver and an in-memory one against the next, and putting
  it in the wrong column tells a reader the server never saw it.

## 0.12.2 — 2026-08-12

- **Bug fix:** a create settles on the id the driver stored it under. The
  optimistic layer staged the new row under the id the flash minted and threw
  away the record the write returned, so a driver that keeps its own key space
  (a fully-qualified `table:key`) left the scenery showing one record as two
  rows — the staged one and the refreshed one — and handed out a key nothing
  upstream answered for. The staged entry now moves onto the id the master
  reports, and the servo binds to it. `Dio::flash_returning_id` is the flash
  that reports where the row landed.
- **Bug fix:** a local quicksearch reads every kind of value, not only text.
  A scenery that holds all of its rows filters them itself, and the predicate
  compared `Text` alone — so a record id, a number, a boolean, and any field
  inside a nested object or array never matched, while the same search run
  against the data source found them. Numbers, booleans and record ids now
  compare as text (the same shape a source-side `<string>` cast produces), and
  the search descends into arrays and objects.

## 0.12.0 — 2026-07-30

**The debug stream reads like a log, not a struct dump.**

Every line is now `<datasource>  <tag>  <clause>` — a scannable left edge and one
clause of plain English, with units a reader thinks in (`3.0s`, `24KB`,
`200,000`, `0.1%`). The `tag` is the grep anchor and comes from a closed set;
see the `debug` module docs for the vocabulary. Field-per-value output is gone.

- **New lines.** A Dio announces its own creation and whether its cache table
  starts empty. A scenery states what its source can and cannot do, and which
  loading shape follows, once at open. A viewport reports the range a consumer
  declared and how many scroll events the debounce absorbed into it. Sort and
  search say whether the work was pushed to the source or done over held rows.
- `stats::debug_summary_lines` renders in the same shape and human units, and
  `emit_debug_summary` is now a no-op unless some datasource opted in — so an
  embedder can call it unconditionally on the way out.
- Request ids start at 1.

**A paged view no longer keeps stale row positions across a sort change.**
Rebuilding the index→row map from the cache placed an arbitrary subset of the
*previous* order at rows 0..N of the new one — correct rows in wrong places,
mixed with correctly-placed rows wherever a later fetch landed. A paged,
single-pass view whose master orders server-side now drops its positions (the
cached records stay) and refills the visible window. Views holding the complete
set still sort locally, which is both right and instant — and "the complete set"
is counted over the rows matching the current query, so a cache full of rows a
search excludes cannot stand in for coverage of the narrowed one.

- `debug::dur`, `bytes`, `num` and `pct` are public. The stream is a shared
  format and `vantage-diorama-aggregate` writes into it; two crates printing the
  same quantities two ways is what the format exists to prevent.
- The inferred-total line is emitted only when the total moves, which is the
  rule the stated-total line already followed. A reload that keeps landing on
  the same short page used to repeat it once per fetch.

## 0.11.0 — 2026-07-30

**The official per-datasource debug stream.**

`LensBuilder::debug_datasource(name)` turns on a curated, greppable log
stream for one datasource at a time, under the single `vantage_diorama::debug`
target at `info` — every line carries `ds=<name>`, every per-dio line also
`dio=<master table name>`. Off is the default and off means nothing is
emitted and nothing is paid for: every call site checks the tap before doing
any work a line needs, not just before formatting it.

- **Load lifecycle.** `"load dispatch"` / `"load return"` / `"load failed"`,
  correlated by a per-dio `req=N`, report the requested and effective ranges,
  what was already cached, and the sort/search in play. `"cache hit —
  viewport served locally"` marks a viewport a fetch never touched.
- **Cache evidence.** `"cache write"` reports new vs. updated rows and the
  running cached percentage of the known total; `"cache seed"` reports
  whether a scenery opened warm or cold. `"total"` reports the grand total
  and where it came from — stated by the source, inferred from a short page,
  extended past an inferred horizon, or clamped at a hole a source promised
  but never delivered.
- **`"state"`** reports every `LoadState` transition (`Loading` / `Partial` /
  `Complete`) with the reason that drove it.
- **`"columns"`** is the wide-data detector: what a chunk actually carried
  against what was demanded, with a sample of the received field names and
  the payload's encoded size.
- **Census.** `"census: <kind> <verb>"` fires on every table-scenery,
  record-scenery, and servo open/close, with the live counts of each on that
  Dio and a process snapshot (uptime, CPU time, peak RSS).
- **Two-pass.** `"list page dispatch"` / `"list page return"` cover the list
  pass; `"detail pass"` reports what a detail sweep queued against what was
  already complete.
- **Exit summary.** `stats::debug_summary_lines()` / `emit_debug_summary()`
  render the session's fetch ledger, live consumer counts, and process stats
  as a final block — unconditional, independent of whether the tap was ever
  turned on.

## 0.10.1 — 2026-07-30

- **Search rides the chunk pipeline.** `ChunkQuery` carries the scenery's
  search text into `on_load_chunk`; `set_search` pushes down to a master that
  `can_search` and falls back to an eager local predicate otherwise. A paged
  view keeps its rows in place while the narrowed window loads
  (stale-while-revalidate) instead of collapsing to zero on every keystroke.
- **Unknown-total windowed sources grow on scroll.** A viewport pressed
  against the inferred end probes past it even when fully cached (the horizon
  probe), so a source that never states a total no longer walls the set at
  its first page — with a grid-step-scroll regression test.
- **Warm reopens get their final geometry before any fetch.** A stated grand
  total is remembered in the cache meta and restored at seed; paged views
  seed from a warm cache and settle at once, while a cold cache keeps the
  loading state.

## 0.10.0 — 2026-07-28

**A scenery reads its own shape, not its lens's offers**

One Lens per datasource carries every callback any table under it might need —
`on_start` to copy a set whole, `on_load_chunk` to window a pageable one. Which
one applies is a property of the *master*, decided per scenery at open. Several
places asked the lens instead, and under a shared lens the lens's answer is
always "both", so they got it wrong.

- **A landed eager seed reaches sceneries again.** `is_chunk_loaded` decided
  paged-vs-eager from "does this lens register an `on_load_chunk`". Sharing one
  lens made that always true, so an eager scenery answered a landed dataset by
  re-fetching a viewport it never fetches through. Its rows sat in the cache and
  the grid stayed empty for as long as it stayed open — reopening it worked,
  because the open path seeds from what is by then a warm cache. It now reads
  the shape recorded at open.

- **`DioEvent::Seeded`** — the eager loader announcing that the whole set is in
  the cache. Distinct from `DatasetChanged`, which says only "membership moved,
  re-derive however your shape demands": this says what landed and where, and
  every scenery whose rows come from the cache answers it the same way. The
  enum is now `#[non_exhaustive]`, so the next variant will not be a breaking
  change. **Matches on `DioEvent` need a fallback arm.**

- **A grid no longer paints "no rows" over a load in flight.** Settling is what
  ends a view's loading state, and two paths did it too early: a paged scenery
  reseeding from an empty cache (a grid applying its default sort at mount
  triggers exactly this, milliseconds before the first fetch dispatches), and an
  eager one reseeding while its background copy was still running. An empty
  cache and an empty table are indistinguishable from the cache alone;
  `seed_complete` on the Dio is what tells them apart.

- **`LoadState`** (`Loading` / `Partial` / `Complete`) on `TableScenery`, with
  `load_state()` and `is_loading()`. Consumers waiting for rows can wait on the
  state instead of assuming `open()` implies data.

- **A fetch ledger** in `stats`: per table, how many windows were requested, how
  many were requested more than once, and how many rows came back that the cache
  already held. Waste is invisible without counting it.

- **`mark_settled` logs its caller.** Which path settled a scenery is the whole
  question when a grid empties too early, and the flag records only that someone
  did.

- Chunk loads write once per page rather than once per row — a redb transaction
  and its durability barrier per row made a hundred-row page cost a hundred of
  them.

- A source that overstates its total no longer loops: rows it will not serve are
  asked for a bounded number of times, then the set is capped at what arrived.

- Two-pass hydration prioritises rows by their **displayed** position, so a
  sorted view hydrates what is on screen rather than what happens to be early in
  the index.

## 0.9.0 — 2026-07-27

**Client-side search is gone, and so is the augmentation spec layer**

Two removals, both of machinery that promised more than it delivered.

- **`TableScenery::set_search` and every local search path are removed.** The
  matcher existed twice — once in the scenery's reseed chain, once hand-inlined
  in the Dio facade's `read()` — and both scanned every text field of every
  cached row. A search that cannot be pushed down is a filter over whatever the
  cache happens to hold, which on a partially-loaded set is a different answer
  from the one the user asked for. `QueryDescriptor::search` / `with_search` go
  with it.

- **The Dio facade no longer advertises `can_search`.** It was `true` on the
  strength of that local fallback alone. With the fallback gone the facade has
  no search of its own and nowhere to forward a term to, so it reports `false`
  and `add_search` refuses. Accepting a search, silently not running it, and
  returning the unfiltered set is the failure this prevents. Narrow the master
  vista directly for a server-side search.

- **`AugmentSpec`, `SourceSpec`, `FetchSpec`, `SetOp` and `lower_augment` are
  removed**, along with the `rhai` feature that gated the lowering. Nothing ever
  deserialized them: every consumer describes its augmentation in its own config
  vocabulary and builds `Augmentation` in Rust, so the spec layer was a second
  spelling of the same idea with a single test as its only caller. Scripted
  narrowing is still available — build the closure with
  `vantage_vista::augment_source_closure` (vista's `rhai` feature) and hand it
  to `Source::Build`.

- **`Fetch::Batched` is removed.** Its only arm returned "not yet implemented",
  and its only constructor was `FetchSpec::Batched`.

## 0.8.8 — 2026-07-27

**An augmented grid stops flickering, and its detail sweep converges**

Three defects on the two-pass path, all visible on one screen: a grid over ~870
rows whose default filter chip narrows on an augmented column, so the whole
index has to hydrate before the predicate can be evaluated.

- **`refresh_index` published the unfiltered row set before the filtered one.**
  It wrote the raw index-order map into the visible map and only then awaited
  `reseed_filtered` to replace it. `row_count` and `row` read that map
  directly, and the reseed's per-id cache reads take ~80ms over an 870-row
  index — so for that window a refined grid served its entire *unfiltered*
  candidate set in source order (872 rows where the filter kept 37), headed by
  a row the filter exists to hide. A consumer repainting on a timer while rows
  hydrate lands inside the window about half the time, which reads as rows
  briefly reordering and the first row's values blanking, then snapping back.

  It now publishes exactly one map: a refined view's is the filtered, sorted
  set; an unrefined view's is the index's own order. Same off-to-the-side
  discipline the function already applied to the index spine.

- **Rows with no detail record were re-fetched forever.** A row that hydrates
  and finds nothing keeps its augment gap, so the gap rule re-enqueued it on
  the next sweep: hydrate → still gapped → generation bump → sweep → hydrate.
  Where absences are common that is a permanent background sweep — measured at
  ~33 detail fetches/sec that never finish, each rewriting its row and
  broadcasting `RecordChanged`, i.e. a continuously repainting consumer.

  `DioInner::augment_settled_empty` remembers them. The periodic ticker no
  longer clears it — `Dio::refresh` (explicit) re-probes, the ticker does not,
  because a scheduled re-pull of the master is no evidence the detail source
  changed. Clearing on a timer defeated the set entirely: every settled-empty
  row was un-settled, re-fetched, found empty again, re-settled, and wiped
  again on the next tick.

- **The sweep re-derived what it already knew, once per row per pass.** Its
  skip rule is "`Complete` and no augment gap", and the gap half can only be
  answered from the record — one cache read per row, on every pass, including
  for rows long since settled. Hydrating 835 rows cost ~120k reads, and it made
  false the "dedups against already-`Complete` rows" assumption that a
  consumer's viewport re-issue on each generation bump relies on.

  `DioInner::augment_settled` memoizes the rule, so a settled row costs a
  lookup rather than a read. It memoizes the whole rule rather than standing in
  for it, which is what keeps it sound — `CacheStatus` alone would not be, since
  a cache warmed by plain inserts stores rows `Complete` without ever running
  the detail pass. Cleared on every refresh, unlike `augment_settled_empty`:
  the refresh pass demotes changed rows to `Incomplete` to drive their refetch,
  and a memo saying "settled" would mask that.

- The event bus logs when it drops events. A lagged reactor re-derives the
  whole set, which was previously indistinguishable from a legitimate
  whole-set refresh; a steady trickle means some producer is outrunning the
  reactor.

## 0.8.7 — 2026-07-26

- **Stop the test suite asserting on speed.** `wait_for_gen` allowed 500ms for a
  generation bump — in seven near-identical copies across the test files — and
  `settle()` slept 80ms against a 50ms viewport debounce. Both read as
  correctness checks and were really deadlines: on a CI runner building and
  testing the rest of the workspace alongside them,
  `refresh_after_reorder_does_not_duplicate_rows` timed out with no bug behind
  it.

  The waits now bound a *hang* (10s) rather than a duration, and `settle()`
  leaves real headroom over the debounce. Nothing about the code under test
  changed, and the suite still finishes in about the same time — a longer limit
  costs nothing except on a genuine failure, which now fails rather than hangs.

## 0.8.6 — 2026-07-26

**`set_sort` and `set_search` work on a two-pass scenery**

- On an augmented (two-pass) table, changing the sort on a live scenery did
  nothing. A grid opened without a sort could never be sorted at all; one opened
  *with* a sort picked up a change only if some unrelated `RecordChanged`
  happened to fire afterwards. `set_search` had the same defect. Header clicks
  and a page's `default_sort` both go through this path, so on an augmented
  table neither had any effect.

  Two causes, both fixed:

  - `resort` — the handler for a live `set_sort` — rebuilt the visible map from
    the query index in the index's own order, and never called
    `reseed_filtered`, which is the only code that applies a condition, sort or
    search over the cache. It now does, for a refined view.

  - `local_refine` was a `bool` computed once when the scenery opened and never
    revisited, so a view opened with no query stayed "unrefined" for life — and
    the two other call sites that would have applied the new order are gated on
    it. It is now derived from the query as it stands, and the stored field is
    gone. A value that is a function of mutable state should not have been
    cached beside it.

- No behaviour change for single-pass sceneries, for two-pass views opened with
  a query, or for `titles_only` pickers (which keep raw list order).

- The existing `sort_change_restarts_augmentation_without_scrolling` test had
  encoded the defect: after sorting by `branch` ascending it asserted the row
  order the fixture lists in, which is only what you see when the sort is
  discarded. It now expects the sorted order, and waits on that order rather
  than on the row merely being `Fresh` — the pre-resort map already satisfies
  the latter, which is how the stale expectation went unnoticed.

## 0.8.5 — 2026-07-26

Review fixes for the 0.8.0 draft-servo release (never shipped as 0.8.1),
plus augment-pass corrections.

- **Identity leaves the draft.** A `Uuid` servo binds its minted id
  without seeding it into `data` — an untouched form is clean,
  `flash()` on it fires nothing (no more blank `{id}` inserts), and the
  insert record picks the id column up at flash time instead.
- **Overlapping flashes on one servo no longer leak the optimistic
  stage.** The post-resolution measurement (and the `Tracking`
  transition) now runs only for the LAST in-flight resolver — an
  earlier one would have absorbed a sibling flash's still-staged cache
  value as upstream truth and released locks early.
- **`Auto` binds the returned id before seeding the cache.** If the
  cache patch fails after the returning insert succeeded, the servo
  keeps the created row's identity — a retry targets that row instead
  of running a second returning insert (a duplicate).
- **`Auto`'s write-route bypass is a documented contract**: the
  returning insert has no id to stage or route, so `on_flash`
  validation/capability does not apply to it — use `Uuid` where the
  route must own the write.

**Augment passes**

- **A tagged null counts as an unfilled augment column.** `has_augment_gap`
  compared against a bare `Null`, so a driver that wraps its absent value in a
  CBOR tag (SurrealDB's `NONE` arrives as `Tag(6, Null)`) read as *filled* — the
  row never re-entered the detail pass and its augmented columns stayed empty
  for the session.
- **Rows with no detail behind them stop being re-fetched.** A row whose detail
  source legitimately returns nothing kept its gap forever, so every sweep
  re-enqueued it — a permanently-gapped row spun the scheduler at fetch rates
  that showed up as constant background load. Settled-empty ids are remembered
  until a refresh clears them.
- **`TableScenery::set_filters` — runtime equality filters over the cache.**
  Grid filter chips set `column == value` terms that AND with the query's own
  conditions and are evaluated locally, which is what lets them reference
  **augmented** columns (those exist only after hydration, so the master can
  never answer them). Kept separate from `conditions` so chips can't clobber
  query narrowing, and out of the shared index key so they refine per handle.
  An empty vec clears.
## 0.8.4 — 2026-07-26

**The facade Vista honours condition, order and search**

- `dio.vista()` now implements `add_eq_condition`, `add_order` / `clear_orders`
  and `add_search` / `clear_search`. It previously advertised `can_order` and
  `can_search` — inherited verbatim from the master — while implementing
  neither, so a caller that trusted the flags got `Unimplemented`. The flags are
  now unconditionally true, and honest: the facade pushes a clause into the
  master when the master can answer it, and answers it over the cache when it
  cannot.

- **Clauses are tried, not predicted.** A capability flag describes a driver,
  not whether it accepts one particular column, so each clause is offered to a
  private clone of the master and whatever it refuses is applied locally. A
  pushed-down clause is answered over the master's whole set — authoritative,
  rather than covering only what the cache happens to hold.

- **An augmented Dio always answers from its cache.** Augment columns exist only
  there, so reading a narrowed master would both drop their values from the rows
  and make a filter on one match nothing.

- **Every facade column is flagged `ORDERABLE` and `SEARCHABLE`.**
  `Vista::add_order` refuses a column without the flag, and drivers set it only
  for columns their own engine can sort — CSV sets it for none. Refusing on that
  basis would deny a sort the Dio can perfectly well perform over its cache.

- Narrowing is **per handle**: two facades over one Dio sort independently, and
  `clone_shell` carries the narrowing without sharing it. An unnarrowed facade
  is unchanged — still a plain cache read.

- Local ordering keeps absent values last in both directions, compares numbers
  numerically across the integer/float boundary, and breaks ties on id so the
  same rows always come back in the same order. Conditions resolve dotted paths
  into nested values.

## 0.8.3 — 2026-07-26

- **`CacheBackend::list_tables` / `drop_table`** — enumerate the tables inside a
  backend, and reclaim one by name. Both carry defaults (empty list, no-op), so
  existing backends compile and behave unchanged; `RedbCache` and `MemoryCache`
  implement them for real.

  These exist for consumers that keep every query variant of a datasource in one
  file, one table per variant, rather than encoding the variant in a filename.
  That shape needs a way to find and drop variants that fall out of use —
  otherwise a name nothing asks for again is simply orphaned. `drop_table` also
  forgets the memoized handle, so reopening the name yields a fresh table
  instead of one pointing at deleted rows. A table opened but never written to
  does not exist yet and is not listed.

## 0.8.2 — 2026-07-25

- **Viewport skip logging** — `fire_chunk_load`'s "no `on_load_chunk`
  callback" skip drops from WARN to DEBUG, matching the "visible fully
  cached" skip beside it. An eager lens holds every row and registers no
  chunk callback, so a viewport it can't page for is a steady state, not
  a fault; any consumer that re-drives the viewport on a timer (a
  relation list's periodic re-pull, `refresh_loaded_viewport`) emitted
  one warning per tick indefinitely. No behaviour change — the skip
  itself is untouched.

## 0.8.0 — 2026-07-24

Breaking: the servo becomes a **change draft**, structured save
rejections, and servo-owned identity.

- **Draft semantics** — `Servo::flash()` no longer settles the baseline
  optimistically at fire time. Setpoints stay locked through the write
  (status `Pending`); the bus task holds absorbs off while the servo's
  own flash is in flight, so the optimistically staged cache value can't
  masquerade as an upstream measurement and release the locks early. On
  resolution the servo takes one deliberate measurement: a confirmed
  write converges the draft clean (fields re-edited mid-save stay
  locked); a rejected write restores the baseline while **keeping the
  user's setpoints** — the draft survives a failed save, still dirty.
- **`FlashRejection`** — a structured refusal (`message` + per-field
  errors) that rides the `VantageError` source chain: an `on_flash`
  route returns `FlashRejection::new(..).with_field(..).into_error()`,
  and `ServoStatus::Failed` now carries the recovered rejection instead
  of a bare `String` (breaking for matchers; unstructured failures
  arrive message-only, so consumers handle exactly one shape).
- **`IdStrategy` + `Dio::servo_new(strategy)`** (breaking signature) —
  identity is the servo's, not the form's. `Uuid` (default) mints a
  time-ordered UUID at creation and commands it into the id column, so
  a retried create reuses the same id (a lost confirmation resolves as
  a noop patch, never a duplicate). `Auto` runs the master's returning
  insert inside `flash()` and binds the servo to the created row.
  `FromRecord` keeps the previous behavior (id from the record's id
  column at flash time).

## 0.7.4 — 2026-07-23

- `TableSceneryBuilder::where_op(col, op, value)` and the `OpCondition` type —
  non-equality filters (`!=`, `<`, `in`, …) applied locally over the cache, the
  fallback for operators the master vista can't push. Kept in a channel separate
  from the equality `where_eq` path and folded into the query-variant cache key
  so a filtered scenery gets its own ordered index. The Dio facade passes the
  master's `can_filter_operators` through.
- Sort now keeps empty (`None`) values **last regardless of direction**.
  Previously blanks sorted to the top in ascending order (the direction reversal
  flipped null placement along with everything else).

## 0.7.3 — 2026-07-23

- `DioEvent::WritePending` and `DioEvent::WriteReverted` carry the
  staged flash's `kind: FlashKind`, so listeners can tell whose failure
  a revert is. A `Servo` only enters `Pending`/`Failed` for editing
  kinds (Patch/Replace/Insert) — a failed toolbar Delete of the same
  record no longer reads as the edit form's "Save failed". Row statuses
  (`PendingWrite`/`WriteFailed`) still apply to all kinds. Exhaustive
  matches on these variants need the new field (`..` suffices).
- `FlashKind` is `Copy`.

## 0.7.2 — 2026-07-23

- **`Dio::get_ref_target(relation)`** — open a relation's bare,
  unconditioned target as a new Dio sharing this Dio's Lens (cache table
  named after the target). The scenery behind a reference dropdown: every
  eligible row of the target, searchable through the normal quicksearch
  pipeline.
- **`WeakDio`** — a non-owning Dio handle (`Dio::downgrade()` /
  `WeakDio::upgrade()`) for registries and inspection routes that must
  observe a Dio without keeping its pipeline alive. A failed upgrade
  means every strong holder released it.
- **`stats::live_counts()`** — live-instance census of Dios, table/record
  sceneries, and servos, maintained by RAII tallies on the internal
  state structs. Embedders log it periodically to verify that closing a
  view really releases its pipeline instead of accumulating leaks.
- `RedbCache::open` instrumentation: each open logs its duration and file
  size, and redb's repair callback is wired so a repair pass (the
  full-file scan after an unclean shutdown) is visible in the log — slow
  opens are attributable instead of mysterious UI stalls.
- Docs: drop the intra-doc link to the private `QueuedFlash` in the
  `worker` module docs (rustdoc `-D warnings`).

## 0.7.1 — 2026-07-22

**Flash-pipeline hardening: effective caps, reconcile-while-pending, drain-not-drop**

- **`Dio::write_capabilities()`** — the effective write capabilities, and
  the one gate UI chrome asks before offering add/edit/delete. Master
  caps by default; a registered `on_flash` route lifts all three, because
  the route — not the master — is then the writer (a read-only CSV
  becomes editable, changes landing wherever the route sends them). The
  facade's capability lifting now shares this one definition.
- **Reconcile-while-pending**: a refresh carrying a master snapshot taken
  *before* an in-flight flash can no longer clobber the staged value.
  Rows with a flash in flight are tracked internally; the new
  `Dio::reconcile_value` / `reconcile_values` (the cache write an
  `on_refresh` callback should use for master-copied rows) skip them, as
  do the augment refresh pass (including its vanished-row delete) and
  `ChunkSink::push` (which binds the staged value to the slot instead).
  `patched` stays the ingress for push changes — a live stream is fresh
  by definition; snapshots may be stale, hence the guard. On confirm the
  flash also **re-asserts** exactly the fields it wrote over anything
  that raced into the cache mid-flight, keeping fresher values for
  fields it never touched.
- **Drain, not drop**: every queued flash now carries a strong handle to
  the pipeline, so fire-and-forget writes already accepted keep the Dio
  (master, cache, routes, event bus) alive until they land — dropping
  every external handle no longer discards queued work. The worker then
  exits cleanly on its own.

## 0.7.0 — 2026-07-22

**Servo & ChangeFlash — the outbound half of the photography lexicon**

- **`ChangeFlash` replaces `WriteOp`** as the single outbound currency of the
  write pipeline (breaking). Inbound light is a `ChangeEvent`; outbound light
  is a flash. A flash is frozen at fire time and self-contained: `kind`
  (`Insert | Replace | Patch | Delete | Clear`), `id`, the `patch` (only the
  fields that changed), the `before` pre-image, and the derived `after`
  merge. `Clear` replaces `DeleteAll` and keeps its no-optimism
  special-casing; delete flashes now carry the pre-image for routing and
  audit. `flash.active_record(dest)` binds the merged record to any
  `WritableValueSet` — take the change, re-bind it to wherever it should
  land, `save()`.
- **`on_flash` replaces `on_write`** (breaking): the Lens write route now
  receives the full `ChangeFlash`. Registering a route still lifts
  `can_insert/can_update/can_delete` on the facade regardless of the
  master's own capabilities.
- **`Servo` — the editing companion**, opened via `dio.servo(id)` /
  `dio.servo_new()`. A form is a servo loop over a record: `data` holds the
  commanded setpoints, `baseline` the measured upstream state, and the dirty
  set is the **error signal**, computed by diff. Untouched fields run in
  continuous tracking — upstream changes update them live and they stay
  clean; touched fields lock and hold, and upstream converging on the
  setpoint releases the lock by itself. `servo.flash()` freezes the error
  signal into an immutable flash carrying only the changed fields and emits
  it through the optimistic path; `revert()` releases setpoints; `status()`
  reports `Tracking | Pending | Failed`; `subscribe()` follows the scenery
  generation-watch contract. A servo holds a strong Dio handle so the write
  pipeline stays alive while a form is open.
- The optimistic entry points moved into the flash lexicon (breaking):
  `dio.flash(change_flash)` (was `write_optimistic`) plus `flash_patch`,
  `flash_insert`, `flash_replace`, `flash_delete` conveniences. The route
  now always receives a flash with its pre-image filled.

## 0.6.22 — 2026-07-22

- New `CappedScenery` — a row-cap decorator over `TableScenery`. Every
  consumer of the trait sees at most `cap` rows (`row_count`, `row`,
  `estimated_total`, `has_more` all bounded); viewports clamp to the cap and
  `request_load_more` stops at it, while refresh, sort, search, and
  subscription delegate to the wrapped scenery. The view a UI-level `limit:`
  produces — capping the scenery instead of the hydration viewport means a
  master without windowed loading is never asked to serve a viewport
  contract it can't.

## 0.6.21 — 2026-07-21

- The Dio shell passes `VistaCapabilities::can_traverse_in_columns` through from
  the master vista unchanged (column traversal is lowered into the master's
  query; the cache neither adds nor removes it).

## 0.6.20 — 2026-07-20

- A detached lens `on_start` seed now announces itself once it lands
  (`notify_dataset_changed`). The seed writes through the raw cache with
  no events, so a scenery that opened over the still-cold cache previously
  rendered zero rows until a manual refresh.

## 0.6.19 — 2026-07-17

- Docs: qualify the `VistaChange` intra-doc link in `Dio::watch` (rustdoc
  `-D warnings` under 1.97).

## 0.6.18 — 2026-07-16

- `Dio::watch()` — transparent live updates. When the master Vista advertises
  `can_watch` it subscribes and pipes each change through the new
  `Dio::apply_change(ChangeEvent)`, which reconciles the cache and fires the
  membership-correct bus event (`RecordInserted` — now with a producer — for a
  new row, `RecordChanged` for an update, `RecordRemoved` for a delete, a full
  refresh for a coarse invalidation). When the master can't push, `watch()` is a
  no-op and any `refresh_every` timer keeps things fresh — the reactive stack
  behaves identically either way. Failure is self-correcting, not silent: a
  change that fails to apply triggers a reconcile, and a dropped subscription
  backs off, re-subscribes, and refreshes rather than freezing the view.

## 0.6.17 — 2026-07-15

**Central augment scheduler, notify_* rename, exclusive sceneries**

- Detail fetches are now scheduled by the Dio, not by each scenery: every
  consumer that wants rows hydrated (a scenery's viewport, a facade read)
  registers a queue with the central augment scheduler. Queues drain
  round-robin, so disjoint viewports interleave fairly; an id already in
  flight is never fetched twice — the one fetch completes every queue waiting
  on it. Dropping a scenery withdraws its queued ids; a fetch already in the
  air completes and lands in the cache. `Lens::augment_workers(n)` sizes the
  worker pool (default 1 — deterministic order).
- Renamed: `Dio::invalidate_record` → `notify_record_changed`,
  `Dio::invalidate_all` → `notify_dataset_changed`, and `DioEvent::Invalidated`
  → `DioEvent::DatasetChanged`. The names now say what happened — values moved
  vs. membership/order changed — instead of prescribing what a consumer should
  invalidate. (`ChangeEvent::Invalidated`, the upstream push event, is
  unchanged.)
- New `DioEvent::RecordLoadFailed { id, error }`: a scheduled detail fetch
  failed. Two-pass sceneries mark the row `RowStatus::LoadFailed` while its
  cheap list columns stay visible; the row is retried the next time a
  viewport reaches it.
- `TableSceneryBuilder::exclusive()` — a scenery that never shares its
  instance (identical opens normally dedup; an HTTP watch connection must own
  its viewport). Still counted in the demand union, still released on drop.
- Facade bounded reads (`get_value`, `fetch_window`) hydrate through the
  scheduler — a facade read racing a scenery's viewport shares its fetches —
  and honour a hand-rolled `on_load_detail` lens callback as well as
  declarative augmentation.
- `RecordScenery` aborts its event-bus task on drop (was leaking one task per
  open until the Dio died).
- `RedbCache` and `CacheBackend::open_table(name)` are exported: applications
  can claim their own named key-value tables inside the Dio's redb file.
- The shared `QueryIndex` dedups ids across sceneries racing the same page
  and within a single incoming page.

## 0.6.16 — 2026-07-05

**Augment reconciliation: no flap, gap rule, column demand, stale-while-refetch**

- Refresh reconciliation no longer flaps augmented columns. The list pass may
  paint a column the augment owns (a folder listing's cheap `size` under the
  augment's real recursive size); comparing it demoted every hydrated row on
  every refresh — the visible 0 → value → 0 flap. Augment-owned columns are now
  excluded from the change comparison: an unchanged list row keeps its augmented
  values and fetches nothing, and a `modified` bump demotes exactly the moved
  row. Regression: refresh with unchanged rows issues zero detail fetches.
- The gap rule: an augmentation fetches ONLY rows where the list leaves at
  least one augment column absent/null (a folder without a recursive size); a
  row the list already completes (a file's own `size`) stubs `Complete` and
  never touches the detail source. Un-enumerable augments (empty merge list =
  "lift all") always count as a gap.
- Stale-while-refetch: a demoted row takes the fresh list values but KEEPS its
  augmented values while the refetch is in flight — the staleness lives
  out-of-band in `CacheStatus::Incomplete` (what drives the detail pass), so a
  hot row's size ticks up in place instead of strobing blank once a second.
  Blank is reserved for rows never filled; the list's null placeholder never
  erases a fill.
- Augment log lines carry `dio=` — the owning dio's master vista name (which
  embeds the listing key). Two completion series on one `key=` with different
  `dio=` values means two dios are augmenting the same path: a bug made
  visible in the log instead of inferred from gap arithmetic.
- Column demand: sceneries gain a `columns()` open parameter declaring which
  columns the view actually shows (`None` = everything — existing callers
  unchanged; demand joins the dedup key). The Dio's active demand is the union
  over its OPEN sceneries, recomputed as views open and close, and the augment
  detail pass runs only while that union intersects the augment columns — a
  tree of folder names never pays for folder sizes; the listing beside it
  (which demands `size`) is what starts the fetches, and closing it stops
  them. One get still merges ALL augment columns; already-merged values stay
  when demand drains (they just stop refreshing), and a demotion under drained
  demand leaves the columns blank until re-demanded. The full trigger is now
  demand ∧ gap ∧ visibility.
- Augment observability: `vantage_diorama::augment` logs `augment completed` at
  info with the augment key (e.g. the folder path) and the merged `k=v` pairs,
  `no detail record` at debug, and `row demoted for augment refetch` at debug
  when a list-field move triggers a refetch — enough to watch, live, which rows
  re-augment and why.

## 0.6.15 — 2026-07-05

**Augment details can be fixed Vista handles**

- `Augmentation` now names its detail source through a `Detail` enum:
  `Detail::Catalog(name)` resolves through the `VistaCatalog` per fetch (the
  config/YAML form — behavior unchanged), and `Detail::Fixed(Arc<Vista>)` takes a
  direct handle for get-only side tables that live in no catalog — e.g. a
  folder-size vista a listing Dio augments its rows from, keyed by a row column
  (`source: Column { from: "path" }`). Read-key fetches use the shared handle;
  narrowing sources rebuild a private instance per row via
  `TableShell::clone_shell` (a fixed detail whose shell isn't cloneable errors at
  fetch time). Everything downstream is unchanged: hydration stays lazy and
  viewport-driven with per-id single-flight, merged columns patch rows in place
  as they land, and refresh reconciliation demotes a row whose list fields moved
  (its `modified` bumped) so the standing viewport refetches the augment. (API
  break: `Augmentation::table: String` → `Augmentation::detail: Detail`.)

## 0.6.14 — 2026-07-02

**Server-side ordering when the master can order**

- A paged scenery whose master reports `can_order` now pushes its sort **down to
  the master** and skips the client-side re-sort. `Dio::fetch_window_ordered`
  clones the master per fetch (`TableShell::clone_shell`), applies the sort with
  `add_order`, and reads the ordered `[offset, limit)` window — the shared master
  is never mutated, so differently-sorted views can't race. When the master can't
  order (or can't be cloned) it fetches native order and the scenery re-sorts over
  the cache, exactly as before. The eager (non-windowed) path is unchanged — its
  cache is unordered, so it still sorts client-side.
- `on_load_chunk` callbacks now receive the requesting scenery's `sort`
  (`Fn(&Dio, Range, Option<(String, SortDir)>, ChunkSink)`) and should fetch via
  `Dio::fetch_window_ordered`. (API break: add the `sort` parameter.)

## 0.6.13 — 2026-07-01

**Client-side sort orders numeric columns numerically**

- A client-side sort on a `Float` (decimal) column now orders by numeric value
  instead of by the value's `{:?}` debug string. The comparator only special-cased
  `Text`/`Integer`/`Bool` and fell through to a lexicographic debug-string compare
  for everything else, so a decimal column sorted like text: `657.96` ranked above
  `1826.19` (because `'6' > '1'`). A single such value would wedge itself into the
  wrong slot of an otherwise-ordered list — most visible on a live-updating,
  decimal-valued grid or chart. `Integer`/`Float` mixes now compare numerically
  too; `NaN` sorts as equal so it can't panic the sort.

## 0.6.12 — 2026-06-29

**Chunk-loaded grids: sort survives refresh, count stays live**

- A client-side sort on a single-pass, chunk-loaded (paged) scenery is now
  re-imposed after every chunk load and refresh. A paged master that can't order
  server-side returns rows in its native order on each refetch; the scenery
  re-sorts the freshly-cached rows instead of snapping back to native order, so a
  user's column sort no longer flickers away on the next poll. (Orders the loaded
  rows — the documented cost of sorting a lazily-paged, non-orderable source.)
- A chunk-loaded refresh now re-invokes `total_provider`, so a row that appeared
  (or vanished) server-side since open grows (or shrinks) the row count instead of
  staying frozen at the open-time total.
- **A refresh repaints once, atomically — no intermediate-frame flicker.** A
  chunk-loaded refresh used to bump the generation twice: once when re-counting
  (start of the refresh) and again after the in-place refetch + re-sort landed,
  with a network round-trip in between. The grid repainted in that gap — a brief
  flash of the new row count against not-yet-refreshed/re-sorted rows. Re-count is
  now silent and the forced refetch carries the single repaint, so the new count
  and the refreshed, re-sorted rows appear together.
- **A reordering refresh no longer duplicates/drops rows.** A paged refresh used
  to re-fetch only the last viewport by absolute offset; if the master's order had
  shifted (e.g. a `-last_updated` order a live source keeps bumping), a row that
  migrated into the viewport was left ALSO sitting at its old slot (a duplicate),
  silently evicting another row. Refresh now re-fetches the whole contiguous
  loaded block containing the viewport, so a reorder reshuffles cleanly.
- **Sort / filter on a dotted (nested) column now works.** A condition or sort on
  a column like `launch_service_provider.name` — whose value lives in a nested CBOR
  `Map` (a REST `?mode=detailed` belongs-to object) — used to look up the literal
  flat key, find nothing, and silently no-op. Dotted keys now resolve into the
  nested map.
- **A client-sorted refresh never flashes the master's native order.** While a
  refresh's in-place refetch landed, each chunk row was stamped straight into the
  *displayed* map at its absolute master offset — so for the window between the
  pushes and the re-sort the grid (which repaints on its own timer, not just on
  generation bumps) could repaint the rows in the master's native order, then snap
  back to the client sort. On a paged scenery with an active sort the displayed map
  is now a pure projection of the cache: the chunk loader fills the cache and the
  post-load re-sort is the sole writer of the visible map, so the order only ever
  transitions atomically between sorted states.

## 0.6.11 — 2026-06-28

**Lens reduced to pure caching**

- The legacy `Lens::augment` / `LensBuilder::catalog` builder API is removed;
  configure two-pass augmentation on the Dio with `Dio::augment(catalog, augs)`.
  The Lens now owns only caching strategy and explicitly-registered callbacks
  (`on_start` / `on_refresh` / `on_load_chunk` / hand-rolled `on_list_page` +
  `on_load_detail`).
- Removed the unwired `Lens::on_query` seam and the no-op
  `TableSceneryBuilder::eager()` v1 compatibility stub.

## 0.6.10 — 2026-06-28

- Local emulation only forces full-set hydration when a condition/sort actually
  targets an **augmented** column (whose value is unknown until a row hydrates).
  A condition/sort on a **native** list-pass column now refines the cheap cached
  rows in place with normal viewport-driven hydration — so a two-pass grid with a
  `default_sort` on a real column no longer hydrates the whole table on open.

## 0.6.9 — 2026-06-28

First step of the "Dio owns query semantics" work: the Dio — not the scenery or
the Lens — defines what a table is (its conditions, order, and augmentation), and
re-plugs capabilities the backend lacks by emulating them over the cache.

**Dio owns conditions and order**

- `Dio::with_condition_eq(col, val)` and `Dio::with_order(col, dir)` set the
  table's base query. Every scenery opened on the Dio inherits them; a view can
  still add its own conditions or override the sort.

**Dio owns augmentation**

- `Dio::augment(catalog, augmentations)` configures the two-pass list/detail/
  refresh (previously `Lens::augment`), so Dios sharing one Lens can enrich
  differently. The Dio records its *augmented columns* — the marker that a
  condition or sort on that column is client-side and must run locally.
- `Lens::augment` still works (delegates to the same passes, now in a shared
  `dio::augment_passes` module) and is retired once consumers move to the Dio API.

**Local filter/sort emulation**

- A two-pass view carrying conditions/sort the master can't push down now refines
  its visible set over the cache: rows are filtered and sorted by their hydrated
  values, and the visible set (not the index) drives `row_count`.
- A predicate on an augmented column hides each row until hydration confirms a
  match, so matches appear progressively. Such a view hydrates the whole listed
  set — the documented cost of filtering/sorting on a client-side column.
- A view with no conditions/sort is unchanged (raw index order, gray rows kept).

**In-memory cache**

- `LensBuilder::cache_in_memory()` + a `MemoryCache` backend: process-local, no
  file, but with the same per-Dio table and per-row `CacheStatus` semantics as
  redb — so ephemeral Dios and tests skip the `TempDir` while still exercising
  real `Incomplete`/`Complete` round-tripping. It yields once per operation so
  schedule-sensitive consumers behave the same as on redb.
- `MemoryCache`, `CacheStatus`, and `CacheTable` are re-exported at the crate root.

## 0.6.8 — 2026-06-28

- Formatting only (`cargo fmt --all`); no functional change.

## 0.6.7 — 2026-06-28

- `Dio::get_ref(relation, row)` traverses a reference and returns a new `Dio`
  bound to the narrowed target Vista — mirroring `Table::get_ref` and
  `Vista::get_ref`. The target loads through the normal cache-first,
  failure-tolerant scenery, so a temporarily-unreachable relation source yields
  an empty/stale-but-recovering grid rather than an error; the only synchronous
  failure is a structurally-undefined reference. `Dio` is persistence-agnostic —
  it delegates resolution to the master Vista and wraps whatever it returns.
- `Lens::make_dio_as(master, cache_table_name)` builds a Dio with an explicit
  cache table name (`make_dio` now delegates with `master.name()`). `get_ref`
  uses it to give each parent's traversed target an isolated cache table, so one
  parent's refresh can't clobber another's.

## 0.6.6 — 2026-06-27

- Failed auto-refresh no longer reverts the grid to stale cache. The
  `refresh_every` ticker published `Invalidated` even when its `on_refresh`
  callback failed (e.g. the source returned a 503), forcing every open scenery to
  reseed from cache — which dropped rows added since the last good refresh. The
  ticker now delegates to `Dio::refresh()`, the same path manual refresh uses: a
  failed tick announces `Refreshing` but does **not** invalidate, so the painted
  rows survive a transient source error; only a successful refresh updates the
  cache and repaints.

## 0.6.5 — 2026-06-26

- Diagnostics surface. `dio.diagnostics().await` returns a `DioDiagnostics`
  snapshot — cache row count, query-index count, and one `SceneryDiagnostic` per
  open table scenery (its registry key, refcount, row count, and a
  `RowStatusSummary` of fresh/incomplete/pending/failed). New
  `TableScenery::status_summary()` backs it. Reads off the dedup registry
  (nearly free) and prunes dead entries, so a released scenery vanishes from the
  report — the basis for a "Diorama inspector" panel and leak assertions.
- Adaptive polling via an app-activity signal. A new `ActivitySignal`
  (`Active`/`Standby`/`Offline`), shared into a Lens with `.activity_signal(..)`,
  drives the refresh cadence: `refresh_every` is the active interval,
  `.standby_refresh_every(..)` the slower standby one, and `Offline` skips
  polling entirely (resuming on reconnect). One signal, set by the UI from
  window-focus / idle / network state, re-paces every Dio's refresh loop at
  once. Replaces the fixed-interval ticker (semantics preserved: still skips the
  t=0 tick).
- No-flicker reload. The master Vista is now swappable, and `Dio::reload(new_master)`
  re-points a Dio at a freshly-built Vista (e.g. after its VistaFactory reloaded
  the YAML/script) and rebuilds the cache from it — without tearing the Dio down.
  Open sceneries keep their current rows visible until the new data is staged and
  swap atomically on a single trailing `Invalidated`, so a grid never flashes
  empty even when the dataset changes wholesale. `Dio::master()` now returns
  `Arc<Vista>` (was `&Vista`); the `dio.vista()` facade snapshots its schema at
  construction. Stale per-query indexes are dropped on reload.
- `titles_only()` table-scenery projection — the dropdown / autocomplete shape.
  A picker binds to the same `TableScenery` a grid does (visible band →
  `set_viewport`, typeahead → `set_search`), projected to the title columns. On
  an augmented (two-pass) lookup, `titles_only` **suppresses the detail pass**:
  the picker serves the cheap list-pass rows and never pays for per-row
  hydration, so a large lookup opens a picker as cheaply as it lists. A
  `titles_only` picker keys distinctly in the dedup registry from a full grid
  over the same query, so neither inherits the other's hydration.
- Optimistic writes. `Dio::write_optimistic(op)` (and the `patch_optimistic`
  shorthand) stage a write in the cache and announce it (`WritePending`) before
  the write-through runs, so a form edit shows instantly as
  `RowStatus::PendingWrite`. On success it settles to `Fresh` (`RecordChanged`);
  on failure the cache pre-image is restored and the row flips to
  `RowStatus::WriteFailed` (`WriteReverted`) — the view reverts rather than
  keeping a value that didn't save. The edit reflects across every bound scenery
  via the existing `RecordChanged` fan-out. Two new bus events (`WritePending`,
  `WriteReverted`) are handled by both `RecordScenery` and `TableScenery`; the
  previously-unused `RowStatus::PendingWrite` / `WriteFailed` now have producers.
- Soft-refresh sort for augmented (two-pass) grids. Changing a two-pass
  scenery's sort (or search) now rebuilds the ordered index for the new variant
  and **restarts the detail pass for the visible window** — augmentation resumes
  without the user scrolling. Previously `set_sort` dropped two-pass sceneries
  onto the single-pass reseed path, which never re-listed the variant nor
  re-issued the viewport, so hydration silently stalled. The reorder re-seeds
  from cache in one atomic swap (the grid never blanks), a previously-seen sort
  reorders with no refetch, and a scenery that mutates its own sort/search in
  place leaves the dedup registry (it's no longer the shareable canonical view
  for the original query).
- Deduplicating scenery registry. Opening a `TableScenery` for a
  `(conditions, sort, search)` that is already live now returns the **same**
  shared `Arc` — one reactor, one cache window, one in-flight fetch — instead of
  standing up a parallel copy, so many widgets over the same query (a grid plus
  its dropdowns, a row shown twice) cost one scenery. Lifecycle is refcounted:
  when the last handle drops, the scenery's tasks are aborted, cancelling any
  outstanding chunk load or two-pass detail hydration — a closing grid stops
  pulling — and the registry entry is evicted. New `Dio::live_table_scenery_count()`
  exposes the registry (seed for the diagnostics surface).
- Scriptable test source. `MockShell` gained live, by-ref dataset mutation
  (`set_record` / `set_field` / `remove_record` / `clear_records`) so a test or
  example can edit the upstream mid-run and have the next read/refresh observe
  it. The BDD harness builds on this with virtual-time latency and counted
  fault injection (`tests/features/source_control.feature`), giving the diorama
  machinery a deterministic stand-in for a slow/failing/mutating transport —
  no network required. Foundation for the upcoming async-native transport.
- Non-blanking refresh for chunk-loaded (paged/lazy) table sceneries. A refresh now
  re-fetches the last viewport in place — fresh rows overwrite the cached slots, and a
  failed refetch leaves the existing rows untouched — instead of clearing the cache and
  waiting for a refill. Previously any refill lag or error (e.g. a slow/`504` page) left
  the visible rows blank while their count survived.
- Refresh-on-open now hits the server even when the cache seed already filled the range. The
  cache is id-keyed (arbitrary order) but the server applies the query's ordering, so the open
  fetch uses `force_load` to replace the seed with ordered rows — a freshly-opened grid is ordered
  without a manual refresh.
- A chunk load only bumps the generation when it actually changes a visible row. `write_chunk_row`
  skips a slot that already holds the same `Fresh` record, so a refresh that re-fetches
  byte-identical rows no longer triggers a repaint.
- A short page (fewer rows than the requested window) is treated as the end of the set, so the
  grand `total` is derived from the fetch itself (no separate count request). This self-corrects a
  list opened before its rows existed, whose `total` was counted once at 0 and would otherwise
  never grow. `set_search` also drops the stale cached total, since a new query matches a different
  set.

## 0.6.2 — unreleased

Generic augmentation: wire a **second** Vista into a `Dio` to enrich each master row,
loaded one-at-a-time and merged on top. The master is listed cheaply; each visible row
resolves a detail Vista from a `VistaCatalog`, fetches its record, and merges chosen
columns. The detail source may be the same Vista (the former cmd two-pass) or a
different backend entirely (REST master enriched by a cmd script, or vice versa).

- New `augment` module: `Augmentation { table, source, fetch, merge }`, with
  `Source::{Id, Column, Build}` (closures — Rhai is one factory via `lower_augment`) and
  `Fetch::{PerRow, Batched, Custom}`. `AugmentSpec`/`SourceSpec`/`FetchSpec` are the serde
  (YAML) forms; `lower_augment` lowers them.
- `LensBuilder::augment(...)` + `.catalog(...)`. Registering augmentations engages two-pass
  and synthesizes the list, detail, and refresh-reconciliation passes (the reconciliation
  formerly hand-written in the vantage-ui app now lives here). Each pass is synthesized only
  if the caller didn't supply one.
- The synthesized list pass is capability-aware: it pushes the window down via
  `fetch_window` when the master advertises `can_fetch_window`, else lists and windows
  locally — no more whole-set over-fetch on every page where the backend can window.
- Now depends on `vantage-vista-factory` (catalog resolution + per-row narrowing reuse) and
  adds an optional `rhai` feature (forwards to `vantage-vista/rhai`).

## 0.6.1 — unreleased

- The cache shell now passes `can_fetch_window` through from its master Vista, so a cached REST/SQL
  source still advertises random-access windowing.

## 0.6.0 — unreleased

- Coordinated 0.6 release; internal dependencies realigned to 0.6. No public API changes.

## 0.5.7 — 2026-06-07

Two-pass progressive loading for slow data sources: a cheap **list pass** renders
immediately and expensive per-row **detail** hydrates lazily as rows scroll into
view, without blocking the UI. Engages only when a `detail` callback exists —
SQL/CSV/single-pass paths are unchanged.

- Persist `RowStatus` in the detail cache (envelope of `status + cbor body`) and
  add the `Incomplete` variant. The detail table is keyed by Vista name and shared
  across all filter/sort variants, so hydration resumes after restart and a
  `Fresh` id is never re-fetched.
- Per-query ordered index built by the list pass, keyed by `Vista::index_key`,
  decoupled from the detail store; cached per-key on the `Dio` and shared across
  its sceneries.
- Viewport-driven detail pass hydrates absent/`Incomplete` ids per id, merges the
  detail onto the cached list row (list columns survive), flips it to `Fresh`, and
  bumps the generation; ids already `Fresh` are skipped.
- Sequential no-total paging: pages until a short or empty page, which ends paging
  and freezes the estimated total.
- `QueryDescriptor` carries conditions/sort/pagination into the load callback, so a
  server-side filtered/ordered list pass works.

## 0.5.6 — 2026-06-07

- Pass the new `VistaCapabilities::can_build_ref_via_script` flag through the `Dio` cache
  shell, so a scripted-reference-capable master Vista keeps advertising the capability when
  wrapped for caching. Tracks `vantage-vista` 0.5.4. (Version 0.5.5 was already on crates.io
  without this change; 0.5.6 is the release that actually ships it.)

## 0.5.4 — 2026-06-02

- BDD cache assertions (`cache_record_field`, `cache_record_absent`, `cache_row_count`) now poll
  with bounded retry instead of single-shot asserts, fixing flaky mirror-write scenarios on loaded
  CI where `spawn_blocking` (redb) ops can outlast the virtual-time drain window.

## 0.5.3 — 2026-05-31

- `Dio::removed(id)` clears cached rows before publishing `RecordRemoved`.

## 0.5.2 — 2026-05-23

- Align all internal dependency versions to 0.5+. No public API changes.

## 0.5.0 — 2026-05-23

- Bumped to the 0.5 line to track
  [vantage-table 0.5.0](https://docs.rs/vantage-table/0.5.0/vantage_table/)'s opening of the
  `AnyTable` decommission cycle. No code changes beyond the dependency pin.

## 0.4.5 — 2026-05-22

- `TableScenery::master_capabilities()` exposes the master Vista's capability flags. Lets UI
  delegates pick `set_viewport` for random-access masters and `request_load_more` for cursor-only
  ones.
- `VistaCapabilities` re-exported from the crate root.

## 0.4.4 — 2026-05-20

- Viewport loader now edge-anchors the fetch range. When part of the visible window is already
  cached, the loader anchors the fetch at the cached/uncached boundary and grows it by `page_size`
  in the uncached direction — so dragging slowly across a cached region stops re-fetching what's
  already there. Force-load callers (`request_load_more`) still get the exact range they asked for.
- Viewport loader gained `tracing` spans on the `vantage_diorama::viewport` target — debounce
  absorbtion, skip reasons, effective range, fetch latency, and cache-after counts — for diagnosing
  overfetch and stall behaviour in real UIs.
- BDD coverage extended to the four facade write ops the original `write_path.feature` left out:
  `tests/features/v3_replace.feature`, `v3_patch.feature`, `v3_delete.feature`,
  `v3_delete_all.feature`. Each follows the Insert trio — default-route to master, `WriteFailed` on
  `on_write` error, and the `mock` / `sqlite` Mirror outline.
- `OnWriteMode::Mirror`'s `WriteOp::Patch` arm in the BDD harness now reads-modifies-writes the
  cache so the merged row survives an op that omits columns. `cache.insert_value` is a redb
  full-replace, so the previous arm silently dropped fields outside the partial.

## 0.4.3 — 2026-05-20

- `TableScenery` v2: sparse `BTreeMap<usize, Arc<EnrichedRecord>>` storage replaces the dense `Vec`.
  `row(i)` returns `None` for unloaded indices so virtualised UIs can render a skeleton at that
  slot.
- New `LensBuilder` callbacks: `total_provider(&Dio) -> usize` runs once per scenery open and drives
  `row_count` / `estimated_total` ahead of any rows being paged in;
  `on_load_chunk(&Dio, Range, ChunkSink)` fetches uncached ranges, with
  `ChunkSink::push(idx, id, record)` writing to the cache and the scenery's sparse map.
- New `DioEvent` variants — `ViewportChanged`, `RangeLoaded`, `LoadFailed` — fan out
  viewport-pipeline progress without colliding with `Invalidated`. The reactor ignores its own
  events to avoid loops.
- New `LensDefaults`: `refresh_on_open` (default true) re-fetches the first page in the background
  at scenery open; `viewport_debounce` (default 50ms) coalesces rapid scroll bursts into a single
  fetch.
- `TableSceneryBuilder::page_size` default raised from 50 → 100; `.initial_range(range)` overrides
  the refresh-on-open viewport.
- BDD coverage for the three new contracts: `tests/features/v2_total_count.feature`,
  `v2_sparse_rows.feature`, `v2_viewport.feature`.
- `src/scenery/table.rs` split into `scenery/table/{mod,builder,state,loader,reactor,helpers}.rs` so
  the viewport pipeline and reactor can grow without one monolithic file.

## 0.4.2 — 2026-05-19

- BDD harness now covers the full Diorama surface: Lens lifecycle, write path (`on_write` modes,
  `WriteFailed` events, capability lifting), event path (`ChangeEvent` → `on_event` → cache,
  `TableScenery` generation contract), `refresh_every` skip-first semantics under virtual time,
  multi-Dio cache isolation, and read paths against Mock / CSV / in-memory SQLite via a
  `Scenario Outline`.
- Event-sequence assertions now use [insta](https://crates.io/crates/insta) snapshots so contract
  drift shows up in diff review.
- Fixed a latent bug in `bump_generation` across all three Scenery types: `watch::Sender::send`
  silently dropped values when no receiver was momentarily subscribed. Switched to `send_replace` so
  UIs that drop and re-subscribe always see the latest generation.

## 0.4.1 — 2026-05-18

- New BDD test harness under `vantage-diorama/tests/` using
  [cucumber](https://crates.io/crates/cucumber). Scenarios run on a single-threaded paused-clock
  tokio runtime so refresh/timeout behaviour is deterministic — `tokio::time::advance` is the only
  thing that moves the clock.
- Initial features cover the Phase-1 mock-backend wiring (`skeleton.feature`) and the three Lens
  lifecycle contracts (`lifecycle.feature`): `on_start_blocking=true` parks `make_dio`,
  `on_start_blocking=false` lets it return, and dropping the last `Dio` handle shuts the write
  worker down cleanly.
- Added `#[doc(hidden)]` `Dio::take_write_worker_handle` so the harness can await clean worker exit.
  Not part of the supported surface — `#[doc(hidden)]` is the contract.

## 0.4.0 — 2026-05-18

- Initial release. `vantage-diorama` adds a cached, composable, reactive surface in front of a
  `vantage-vista` `Vista`: `Dio::vista()` hands callers a fresh facade Vista that reads through the
  cache, while writes go to the master and re-emit through the event bus.
- Designed to pair with the schema-on-source `TableShell` shape introduced in
  [vantage-vista 0.4.10](https://docs.rs/vantage-vista/0.4.10/vantage_vista/): the facade shell
  forwards `columns` / `references` / `id_column` to the master, so consumers don't see a stale or
  duplicated schema.
- Pre-release: API surface, scenery types, and event-bus semantics will move before 0.5.

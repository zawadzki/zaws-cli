# zaws-cli

A terminal dashboard for the [zawdam.dev](https://zawdam.dev) portfolio on Cloudflare Workers, built with [ratatui](https://ratatui.rs).

![The Overview tab: status, pages, Worker stats, errors, Paid plan usage and hourly traffic](docs/screenshot.png)

- **Pages**: probes the home page, the blog, admin login, `robots.txt`, `sitemap.xml`, `llms.txt`, a missing page (expects 404) and the MCP endpoint every 10 minutes on production and every 5 hours on staging, with a latency history per page. Each probe is a real request to the Worker and counts toward its usage (about 1,150 requests a day on production, 38 on staging); `r` probes at once, and `p` on the Overview steps the shown environment's interval through 1 minute, 5 and 10 minutes, 1 hour and 5 hours.
  Cached pages (Home, Blog) show the page cache's answer (`HIT`, `MISS`, `STALE`), and misses are yellow in the latency history. A miss is probed once more at once; a second miss lowers health ("production Home not cached").
- **Traffic**: requests per hour for the last 24 hours as a smooth line over a fading fill, errors in red, a dotted average and dashed deploys, error rate, CPU time p50/p99 (bars fill at 100 ms and 2 s; the Paid limit is 30 s), and the latest deployment. A cache line shows when a publish last cleared the page cache, the newest published change and the deploy, read from D1. A published change newer than both (by over a minute) means the publish hook didn't clear the cache: the line turns red and health drops ("production cache stale since 14:05"). Publishing anything again or redeploying clears it.
- **Paid plan**: this month's account-wide requests, CPU time, D1 rows read and written, and D1 storage against the Workers Paid included amounts (calendar month, UTC). Past them Cloudflare bills overage; nothing stops.
- **Logs**: the newest 500 Workers Logs events of the last 24 hours, with a full-width world map below them: an animated arc from each of the top 12 visitor countries (located by Cloudflare's `request.cf`) to the site, the selected event's country in red, visitors near the site counted as local, and the top countries in its title. At 500 events the title shows the oldest loaded time and warns that results may be truncated. `f` shows errors only, `p` shows or hides the app's own page probes (hidden by default; the request and anything it logged), `y` copies the selected event's full JSON (via `pbcopy`), and `enter` shows it alone without borders, for selecting with the mouse: `j`/`k` scroll, space and `PgUp`/`PgDn` page, `g`/`G` jump to the start or end. The selection stays on the same event when the list refreshes.
- A health score from 0 to 100, shown by the site's 3D logo (`assets/z.glb` inside `assets/border.glb`, copied from the portfolio) turning in the status colours (in pixels, as see-through glass with the portfolio's glitch, scanlines and grain, or in ASCII without Kitty graphics): grey while checking, mauve and blue when all clear, yellow and peach when degraded, red when in trouble. The colours are in `logo_colors` in `src/ui.rs`.

In terminals with the [Kitty graphics protocol](https://sw.kovidgoyal.net/kitty/graphics-protocol/) (kitty, Ghostty and terminals built on it, WezTerm, Konsole) the logo, the map and the Traffic chart are drawn in pixels; elsewhere, and while a popup is open, they fall back to ASCII and braille. On start the app asks the terminal whether it shows images, so a multiplexer that drops them (tmux without passthrough) gets braille too. `zaws-cli doctor` shows the answer. Set `ZAWS_GRAPHICS=kitty` to force pixels or `ZAWS_GRAPHICS=off` to keep braille.

When a Cloudflare call fails, its panels keep the last numbers they had and the footer's `stats … ago` keeps counting from them. A panel with no numbers yet shows the error. The health score drops by 11, so the header can't say "All clear" while the data is stale. A failed logs refresh likewise keeps the events already listed and shows the error on the panel's border.

On Overview, `z` shows one panel across the whole tab, which helps on short terminals that drop panels. Press `z` again to step through Pages, Traffic, Errors, Worker and Paid plan, and Escape to return to all panels.

Press `:` for the command palette. Type letters of a command in order (`dpl` finds Deployments), pick with ↑/↓ and press Enter. Each command sends the keys listed beside it.

`o` opens the matching Cloudflare dashboard page in your browser: the Worker from Overview and History, Workers Observability from Logs and Performance, and the selected database from D1. It works after the first successful Cloudflare refresh.

## Ranking route performance

Press `3` for Performance. The initial query covers the past hour for the selected environment. Use `t` for 15 minutes, one hour, 24 hours or since deployment. Press `e` to change environments and `r` to refresh. A failed refresh marks the previous results stale and keeps their original UTC window.

| Key | Action |
| --- | --- |
| `s` or ← / → | Change the sort column. Narrow terminals keep the active column visible. |
| `S` | Reverse the sort order. Missing values stay last. |
| `j` / `k` | Select a route or request. PgUp/PgDn and `g`/`G` also work. |
| `w` | Switch between routes and the 50 slowest recorded requests by wall time across the window. |
| Enter or `i` | Inspect a slow request by ID. Escape returns to the list. |

The tab uses [Workers Logs aggregates](https://developers.cloudflare.com/api/observability/telemetry/methods/query/) for HTTP invocations. Counts can be sampled. Routes retain the HTTP method and omit query strings. Numeric IDs, long hexadecimal IDs, Blog and portfolio slugs, media filenames and generated assets are grouped. An error is a failed Worker invocation or an HTTP response of 500 or higher.

CPU totals and CPU and wall-time percentiles are in milliseconds. [Workers Logs](https://developers.cloudflare.com/workers/observability/logs/workers-logs/) rounds durations down to whole milliseconds, so a recorded zero is valid. A dash means unavailable. Cache hit rate uses only recognized OpenNext cache headers in the recorded responses.

The table covers up to 2,000 triggers ranked by volume. For merged routes, the dashboard uses complete server-side timing distributions or requests percentiles for the combined paths. Each refresh allows one distribution batch and up to 12 combined queries, each covering up to 64 triggers. Incomplete groups show dashes and the panel flags partial results.

## Diagnosing D1 queries

Press `4` for D1. The initial query covers the past 24 hours of the selected environment's database. Use `t` for 15 minutes, one hour, 24 hours or since deployment (`d` also works directly). `e` changes environments and `r` refreshes. `s`, `S` and `j`/`k` sort and select as on Performance. A failed refresh marks the previous results stale.

Each row is a query pattern from [D1 query insights](https://developers.cloudflare.com/d1/observability/metrics-analytics/), labelled with its verb and outer table. String, blob and number literals are replaced with `?` before display, and statements that differ only in literals share a row. Merged rows show dashes for p50 and p95, which cannot be combined. Errors are the share of calls that failed. Counts can be estimated from samples, which the panel notes.

`!` marks a likely full scan: at least 100 rows read per call and ten times more rows read than returned. Check those statements for a missing index. Per-table sizes are not shown: D1 has no `dbstat`, and counting rows would bill a full read of every table.

## History, watch and reports

The dashboard and `zaws-cli watch` record each probe round, the deployments and a per-environment snapshot (24-hour requests and errors, D1 size) in a local SQLite file, `~/Library/Application Support/zaws-cli/history.sqlite3`. Set `ZAWS_HISTORY` to use another path. Rows older than 90 days are deleted on start. Failed checks are stored as labels such as `Blog HTTP 500 · expected 200`. Page bodies, logs and credentials are not stored. If the file cannot be opened or written, the app keeps running and History shows why.

Press `5` for History. It summarises the past 7 days for the selected environment, and `w` switches to 30 days. Each round counts for the time until the next one, at most twice its interval. Uptime is healthy time over observed time. Unobserved time is listed as monitoring gaps and never counts as healthy. Rounds where every page sat behind the Access login are unobserved. An incident runs from the first failed round to the next passing round. If monitoring stops during an incident, the report shows a lower bound and leaves it out of mean recovery.

```sh
zaws-cli watch             # probe and refresh analytics without a screen, printing each round
zaws-cli watch --notify    # also send macOS notifications
zaws-cli report --days 7   # Markdown summary of both environments, 1 to 90 days
```

`watch` uses the dashboard's intervals and makes the same requests. Running it next to the dashboard doubles the probes. It alerts once when an environment fails two rounds in a row and once when it recovers.

## Comparing deployments

A ◆ on Traffic marks an hour with a deployment. Press `D` on Overview to compare the latest five deployed versions. Use `j`/`k` to select a version, `e` to switch environments, `r` to rerun the comparison and PgUp/PgDn to scroll. Enter opens logs filtered by the full [Worker version ID](https://developers.cloudflare.com/workers/observability/logs/workers-logs/) for that rollout, up to the next deployment. Events without a version ID may be absent. Escape returns to the comparison and restores your previous log filters.

Selecting a version queries Cloudflare for up to 60 complete minutes on each side. Both windows shrink equally to avoid adjacent deployments. The rollout minute and the current minute are excluded. Split rollouts, unchanged versions and missing baselines show insufficient data. The request counts, error rates and whole-window CPU percentiles come from Workers Analytics and can be sampled.

Warnings require at least 100 requests in **each** window. Set `ZAWS_DEPLOY_MIN_REQUESTS` to a positive integer to change that minimum. A warning indicates a possible regression and leaves the health score unchanged.

| Metric | Warning threshold |
| --- | --- |
| Error rate | Increase of at least 1 percentage point |
| CPU p99 | Increase of at least 25% and 1 ms |
| Cache hit rate | Drop of at least 10 percentage points, with the same minimum number of recorded cache responses on each side |

Cache and exception details use up to 2,000 Workers Logs events across the comparison. The count in parentheses is the number of responses with a recognized OpenNext or Next.js cache header. A dash means no usable measurement. New exceptions are first-line messages observed only in the later sample. Truncated or unavailable logs disable these details while keeping the analytics results visible.

## Forecasting account usage

Press `u` on Overview to see the account forecast. Escape returns to Overview. The Paid plan meters show usage so far against each allowance. Where space permits, `→` shows the projected total and `+` shows units above the allowance. Only measured usage affects health.

The forecast starts after 24 hours of the UTC calendar month. It divides usage by the elapsed time since midnight on the first day and multiplies by the full month length. The dates above the table show the observation window. A failed refresh keeps that window fixed and marks the result stale. At month rollover, previous totals disappear until the next successful query. A dash means a value is unavailable. D1 storage stays a snapshot.

The USD estimate covers only the four projected overages below. It uses public [Workers Standard](https://developers.cloudflare.com/workers/platform/pricing/) and [D1 Paid](https://developers.cloudflare.com/d1/platform/pricing/) rates. The dashboard hides the combined estimate if any of the four totals is missing.

| Metric | Included per month | USD per additional million units |
| --- | ---: | ---: |
| Requests | 10 million | $0.30 |
| CPU milliseconds | 30 million | $0.02 |
| D1 rows read | 25 billion | $0.001 |
| D1 rows written | 50 million | $1.00 |

Actual charges can differ because of sampling, usage changes, billing dates and account terms. The estimate excludes base fees, storage, other products and taxes.

## Checking page content

Press `v` on Overview to compare the latest production and staging probes side by side. Use `j` and `k` to see the selected check’s full result, then Escape to return. Each column shows its last update age. The two environments run on separate schedules. The times in milliseconds measure when the response headers are available and when the download finishes. Header time is an upper bound on time to first byte. Both measurements exclude content validation.

Each check also reads the response body, so a page can fail with HTTP 200. The Pages panel and help show why.

| Page | Expected content |
| --- | --- |
| Home and Blog | Portfolio title or Blog title and the production canonical URL on both hosts. Blog must list an article. |
| Sitemap | Valid sitemap XML with distinct public URLs, including Home. When Blog lists articles, the newest one must match the dynamic sitemap. |
| robots.txt and llms.txt | Public crawler rules, admin and API exclusions, the sitemap reference, a project link and the GitHub contact link. |
| Admin and missing page | A password form or the Payload login component, and the custom 404 heading. |

The sitemap URL count appears beside the check. The Blog comparison detects a different newest article. The HTML has no shared publication revision for detecting edits to an existing article or Home. Cache headers and the D1 publish and clear times remain available for those investigations.

## Investigating logs

On Overview, use `j`/`k` or the arrow keys to select an error group and Enter to open it. Groups use the first line of each error and include probe errors, so the count matches Overview. Escape returns to Overview and restores your previous Logs selection and filters.

Press `/` in Logs and type a message, URL, exception text or request ID. Enter filters the loaded events case-insensitively alongside `f` and `p`. Use `n` and `N` to cycle through matches. Escape cancels typing or clears an applied search.

With a request ID, `i` shows every loaded event for that ID in the current environment, oldest first, including info lines and stack frames. This uses the existing sample and may show only part of a request. Press `c` to copy the ID with `pbcopy`, Enter for raw JSON, or Escape to return to the filtered list.

Press `l` in the live list to follow the newest match on each 30-second refresh. Moving the selection stops following. Space pauses or resumes the displayed list while background collection continues. Leaving Logs or changing environments ends pause and follow.

Press `t` in the regular list to send the current search to Cloudflare. Pick `1` for 15 minutes, `2` for one hour, `3` for 24 hours, or `d` for the period since deployment. The `d` shortcut also works directly. An empty search requests all events in that range. Cloudflare searches across fields. Each snapshot reads up to four pages of 500 events, subject to retention and sampling. Only matching events are available for inspection, so clear the search before querying for full request context. Use `r` to reload the same window and Escape to return to local logs. A failed reload keeps the previous results marked stale and shows any rate-limit delay.

Press `x` to preview a local export of every filtered row, then Enter to save it in the current directory. Any other key cancels. The new `zaws-*.jsonl` file contains environment, UTC time, recognized level, error flag, HTTP method and status where available. Request IDs and first-line messages become group numbers unique to that file. URLs, headers, bodies, stack traces and other raw fields are omitted. On Unix only the owner can read or write the new file.

## Dashboard layout

The layout is tested at half a laptop screen (85 × 44) and down to 60 columns. On narrower terminals, text gets shorter so nothing overlaps:
- The header shortens tab names (`3 Perf`), then shows only the open tab's name. All five numbers stay.
- The footer shows only whole key hints and keeps `? help`.
- Long values end in `…`. Status codes and times are never cut.

Small terminals drop whole panels, in this order: the logo, Traffic, Errors, Paid plan. Pages keeps its rows first. If even those don't fit, the last row says `+N more`, in red when one of the hidden checks is failing. Help scrolls with `j`/`k`.

## Environments

Production and staging (`e` switches) are the `zawdam-portfolio` and `zawdam-portfolio-staging` Workers and D1 databases. They answer only on their custom domains, `zawdam.dev` and `staging.zawdam.dev`; workers.dev is off.

Staging sits behind Cloudflare Access, so its pages show as "login" and don't count against health. To probe the pages themselves, open Zero Trust, then Access, then Service credentials, and create an Access service token. Allow it in the staging application's policy with the Service Auth action, then store it in the macOS Keychain:

```sh
security add-generic-password -s zaws-cloudflare-cli-access-id -a cloudflare -w
security add-generic-password -s zaws-cloudflare-cli-access-secret -a cloudflare -w
```

You can also set `CF_ACCESS_CLIENT_ID` and `CF_ACCESS_CLIENT_SECRET`. The app sends this token only to staging.

## MCP check

The **MCP** row POSTs a `tools/list` call to `/api/mcp`. Without a key it expects 401 (the endpoint is up and refuses strangers). With an API key (portfolio admin → **Accounts → API keys**) it requires `findProjects`, `findPosts`, `findHomepage` and `uploadMedia` in the tool list. Keys are per environment:

```sh
security add-generic-password -s zaws-cloudflare-cli-mcp-production -a cloudflare -w
security add-generic-password -s zaws-cloudflare-cli-mcp-staging -a cloudflare -w
```

Or set `ZAWS_MCP_KEY_PRODUCTION` and `ZAWS_MCP_KEY_STAGING`. Each key is sent only to its own environment.

## Run

```sh
cargo install --path .        # once, and again after each change
zaws-cli
```

To run without installing, use `cargo run --release`.

`zaws-cli demo` opens the dashboard with the sample data the tests use: both environments, traffic, logs, a week of history with one outage and one gap, and answers for Performance, D1 and deployment comparisons. It makes no network requests, needs no token and keeps history in memory. A yellow DEMO badge marks it. Use it for screenshots or to try the keys.

Without a Cloudflare API token, the app runs only the page probes. Press `?` in the app for keyboard shortcuts and setup instructions.

## Status and diagnostics

```sh
zaws-cli status          # probe both sites and load Cloudflare once, then exit
zaws-cli status --json   # the same as JSON: score, grade, reasons, every check and Cloudflare's state
zaws-cli doctor          # check credentials, token permissions, Access, MCP keys, the thresholds file and history
```

`status` uses the dashboard's health score and does not record history.

| Exit code | `status` | `doctor` |
| --- | --- | --- |
| 0 | All clear (score 90 to 100) | Every check passed or is optional and unset |
| 1 | Degraded (70 to 89) | A check failed |
| 2 | Trouble (below 70) | Not used |
| 64 | Invalid arguments | Invalid arguments |
| 78 | Invalid thresholds file | Invalid thresholds file |

Without a token, `status` judges the probes only, as the dashboard does. A token that is set but fails counts as unavailable stats and lowers the score. `doctor` makes one small read for each token permission and probes staging's home page and each MCP endpoint that has a key. It shows where each secret comes from and its length, never its value, and the account ID's last four characters only.

## Thresholds

Every command reads an optional `~/.config/zaws-cli/config.toml`. Set `ZAWS_CONFIG` to use another file. Missing keys keep these defaults:

```toml
slow_ms = 1500              # a probe slower than this is slow
error_share = 0.01          # errors above this share lower health; five times it lowers health more
quota_share = 0.8           # monthly usage past this share of the included amount lowers health
deploy_min_requests = 100   # requests needed on each side of a deployment before warning
```

`ZAWS_DEPLOY_MIN_REQUESTS` overrides `deploy_min_requests`. An unknown key, a wrong type or an out-of-range value stops every command with the reason and exit code 78.

## Cloudflare token

Under My Profile, open API Tokens, choose Create Token, then Custom token. Give the token these account permissions:

| Permission | For |
| --- | --- |
| Account · Account Analytics · Read | traffic, CPU, D1 usage and query insights |
| Account · Workers Scripts · Read | deployments |
| Account · D1 · Read | database size, and the cache and publish times on Traffic |
| Account · Workers Observability · Read | [Workers Logs queries](https://developers.cloudflare.com/api/observability/telemetry/methods/query/) |

Store the token in the macOS Keychain so the app can find it:

```sh
security add-generic-password -s zaws-cloudflare-cli -a cloudflare -w
```

`CLOUDFLARE_API_TOKEN` in the environment takes precedence. Set `CLOUDFLARE_ACCOUNT_ID` only if the token can see several accounts.

## Test

```sh
cargo test                      # renders all five tabs with sample data at several sizes, checks the health score and keys
cargo test -- --ignored         # probes both sites and runs read-only Cloudflare deployment, performance and D1 queries
```

`docs/screenshot.png` is the demo's Overview at 120 × 42 with the logo facing front. To redo it, run `cargo test screenshot_html -- --ignored`, which writes `target/screenshot.html`, then capture that page in a browser.

# zaws-cli

A terminal dashboard for the [zawdam.dev](https://zawdam.dev) portfolio on Cloudflare Workers, built with [ratatui](https://ratatui.rs).

- **Pages**: probes the home page, admin login, `robots.txt`, `sitemap.xml`, `llms.txt`, a missing page (expects 404) and the MCP endpoint every 10 minutes on production and every 5 hours on staging, with a latency history per page. Each probe is a real request to the Worker and counts toward its usage (about 1,000 requests a day on production, 34 on staging); `r` probes at once.
- **Traffic**: requests and errors per hour for the last 24 hours, error rate, CPU time p50/p99 (bars fill at 100 ms; the Paid limit is 30 s), and the latest deployment.
- **Paid plan**: this month's account-wide requests, CPU time, D1 rows read and written, and D1 storage against the Workers Paid included amounts (calendar month, UTC). Past them Cloudflare bills overage; nothing stops.
- **Logs**: the last 24 hours of Workers Logs, newest first, with the event below. `f` shows errors only, `p` shows or hides the app's own page probes (hidden by default; the request and anything it logged), `y` copies the selected event's full JSON (via `pbcopy`), and `enter` shows it alone without borders, scrollable with `j`/`k`, for selecting with the mouse.
- A health score from 0 to 100, shown by the site's 3D logo (`assets/z.glb` inside `assets/border.glb`, copied from the portfolio) turning in ASCII in the status colours: grey while checking, mauve and blue when all clear, yellow and peach when degraded, red when in trouble. The colours are in `logo_colors` in `src/ui.rs`.

Production and staging (`e` switches) are the `zawdam-portfolio` and `zawdam-portfolio-staging` Workers and D1 databases. They answer only on their custom domains, `zawdam.dev` and `staging.zawdam.dev`; workers.dev is off.

Staging sits behind Cloudflare Access, so its pages show as **login** and don't count against health. To probe the pages themselves, create an Access service token (**Zero Trust → Access → Service credentials**), allow it in the staging application's policy (action **Service Auth**), and store it:

```sh
security add-generic-password -s zaws-cloudflare-cli-access-id -a cloudflare -w
security add-generic-password -s zaws-cloudflare-cli-access-secret -a cloudflare -w
```

Or set `CF_ACCESS_CLIENT_ID` and `CF_ACCESS_CLIENT_SECRET`. The token is sent only to staging.

## MCP check

The **MCP** row POSTs a `tools/list` call to `/api/mcp`. Without a key it expects 401 (the endpoint is up and refuses strangers). With an API key (portfolio admin → **Accounts → API keys**) it expects a tool list, so it also catches a broken key or plugin. Keys are per environment:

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

Or without installing: `cargo run --release`.

Without a token, only the page probes for production run. Press `?` in the app for keys and setup.

## Cloudflare token

Create an API token (**My Profile → API Tokens → Create Token → Custom token**) for the account with:

| Permission | For |
| --- | --- |
| Account · Account Analytics · Read | traffic, CPU, D1 usage |
| Account · Workers Scripts · Read | deployments |
| Account · D1 · Read | database size and tables |
| Account · Workers Observability · Edit | logs. Cloudflare requires Edit even to read them. |

Keep it in the macOS Keychain, where the app looks for it:

```sh
security add-generic-password -s zaws-cloudflare-cli -a cloudflare -w
```

`CLOUDFLARE_API_TOKEN` in the environment takes precedence. Set `CLOUDFLARE_ACCOUNT_ID` only if the token can see several accounts.

## Test

```sh
cargo test                      # renders both tabs with sample data and checks the health score
cargo test -- --ignored         # also probes the live site
```

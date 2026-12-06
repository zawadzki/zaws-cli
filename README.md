# zaws-cli

A terminal dashboard for the [zawdam.dev](https://zawdam.dev) portfolio on Cloudflare Workers, built with [ratatui](https://ratatui.rs).

- Pages probes the home page, admin login, `robots.txt`, `sitemap.xml`, `llms.txt` and a missing page (expected to return 404) every 5 minutes, and keeps a latency history for each page. Each probe counts toward the Worker's usage: about 1,700 requests a day per environment at 5 minutes. Press `r` to probe immediately, or `p` to switch the shown environment's interval between 1 minute, 5 and 10 minutes, 1 hour and 5 hours.
- Traffic shows hourly requests and errors for the last 24 hours, the error rate, CPU time p50/p99, and the latest deployment. CPU bars fill at 100 ms; the Paid limit is 30 s.
- Paid plan tracks this month's account-wide requests, CPU time, D1 rows read and written, and D1 storage against the Workers Paid included amounts. Usage follows the calendar month in UTC. Cloudflare bills overage when you exceed those amounts; the services keep running.
- Logs lists the last 24 hours of Workers Logs, newest first, with the selected event below. Press `f` to show errors only, or `y` to copy the selected event's full JSON via `pbcopy`. Press `enter` to view the event without borders, scroll with `j`/`k`, and select text with the mouse.
- The site's 3D logo (`assets/z.glb` inside `assets/border.glb`, copied from the portfolio) rotates in ASCII and uses colour to show a health score from 0 to 100: grey while checking, mauve and blue when all clear, yellow and peach when degraded, and red when in trouble. The colours are in `logo_colors` in `src/ui.rs`.

Press `e` to switch between production and staging, which use the `zawdam-portfolio` and `zawdam-portfolio-staging` Workers and D1 databases, respectively. Staging's address comes from the account's workers.dev subdomain.

Staging sits behind Cloudflare Access, so its pages show as "login" and don't count against health. To probe the pages themselves, open Zero Trust, then Access, then Service credentials, and create an Access service token. Allow it in the staging application's policy with the Service Auth action, then store it in the macOS Keychain:

```sh
security add-generic-password -s zaws-cloudflare-cli-access-id -a cloudflare -w
security add-generic-password -s zaws-cloudflare-cli-access-secret -a cloudflare -w
```

You can also set `CF_ACCESS_CLIENT_ID` and `CF_ACCESS_CLIENT_SECRET`. The app sends this token only to staging.

## Run

```sh
cargo install --path .        # once, and again after each change
zaws-cli
```

To run without installing, use `cargo run --release`.

Without a Cloudflare API token, the app runs only the production page probes. Press `?` in the app for keyboard shortcuts and setup instructions.

## Cloudflare token

Under My Profile, open API Tokens, choose Create Token, then Custom token. Give the token these account permissions:

| Permission | For |
| --- | --- |
| Account · Account Analytics · Read | traffic, CPU, D1 usage |
| Account · Workers Scripts · Read | deployments, workers.dev subdomain |
| Account · D1 · Read | database size and tables |
| Account · Workers Observability · Edit | logs. Cloudflare requires Edit even to read them. |

Store the token in the macOS Keychain so the app can find it:

```sh
security add-generic-password -s zaws-cloudflare-cli -a cloudflare -w
```

`CLOUDFLARE_API_TOKEN` in the environment takes precedence. Set `CLOUDFLARE_ACCOUNT_ID` only if the token can see several accounts.

## Test

```sh
cargo test                      # renders both tabs with sample data and checks the health score
cargo test -- --ignored         # also probes the live site
```

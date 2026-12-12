# Changes in this build (based on Basalt 1.3.0)

This build adds account sign-in methods, player-head avatars, lower CPU and
memory use, a round of DonutSMP improvements, Discord webhook alerts,
maintenance detection, custom screens, and a GUI cursor fix, on top of the
1.3.0 source.

## Player heads, cookie file import, cookie-login fix (latest)

- **Player heads now load by username.** They're fetched from
  [mcheads.org](https://mcheads.org)'s `/avatar/<name>` API (with mc-heads.net
  and minotar.net as automatic fallbacks) instead of resolving a UUID through
  Mojang, which is more reliable and works for any account. Cached in
  `<data>/heads`. (`src/ui/heads.rs`.)
- **Bulk cookie import from a file.** The Cookies tab takes a `.txt`/`.json`
  file by **Load file** (type/paste a path) or by **dragging it onto the
  window**, and `basalt-cli add-cookies --file <path>` does the same. The file
  can hold many accounts (the existing `---`/`===`/per-line splitting applies).
- **Fixed the cookie `login_required` error.** Microsoft often denies the
  strictly-silent (`prompt=none`) request even for a valid session. The cookie
  sign-in now falls back to the normal authorize, which lets login.live.com
  single-sign-on from the cookies and return a code, so valid cookie sets go
  through. A clear message explains what to export when they genuinely can't.

## Discord webhook alerts (`src/alerts.rs`)

- Posts an alert to a Discord channel (and optionally a toast in the app) when
  a bot is **disconnected**, **kicked**, **dies**, or the server goes into
  **maintenance**. Reuses the existing session/chat/event sources — no new
  polling for these.
- **One event is one alert.** A gate drops repeats: one lost connection
  (however many reconnect attempts) is a single alert, each kick reason is
  reported once, and the same alert for an account is suppressed for a
  configurable time. A successful login re-arms it.
- **Ping safety.** Only a configured Discord user ID can be pinged. Every
  message sets `allowed_mentions` with an empty `parse` list (plus that one
  user when the alert pings), so a kick reason or death message in the alert
  can never ping `@everyone`, a role, or anyone else. `@` in server text is
  also neutralised.
- **No secrets leak.** The webhook URL is validated to be a `discord.com`
  webhook, stored encrypted (like account tokens, via `serde_secret`), and
  never printed in errors or logs (reqwest's URL-bearing errors are redacted).
- **Failures are contained.** Delivery runs in one background task, batches a
  moment's alerts into one message, waits out Discord rate limits, retries
  transient errors, and never blocks or crashes a bot.
- **Customisable** name, avatar, embed vs plain text, title, description,
  footer, images, color and timestamp, with `{event}`/`{account}`/`{server}`/
  `{detail}`/`{count}`/`{time}`/`{uuid}` templates. Settings → Alerts, with a
  **Send a test alert** button; `basalt-cli alerts [--test]`.
- Old 1.3.0 configs that set the DonutSMP page's webhook are migrated to the
  new Alerts settings automatically.

## Maintenance detection (`src/maintenance.rs`)

- Recognises maintenance from chat, titles and kick reasons (and their
  translation keys) by keyword — `maintenance`, `leave`, `limbo` by default —
  and treats a `queue` keyword on the action bar as evidence the account is
  *not* in maintenance. Matching ignores case, color codes and decoration
  (small-caps, full-width and spaced-out letters) and only matches whole words,
  so "left the game" isn't "leave".
- One cancellable 10-second poller for the whole app (no duplicate timers, no
  leak — it stops on exit and is covered by a test). An alert is sent only when
  an account's state **changes**, and a stale sighting is forgotten so a later
  maintenance is reported again.

## Custom screens (`src/screens.rs`)

- A small, data-driven screen model (title, lines, buttons) with a per-bot
  stack: a **stats** screen (live health/session/money/scoreboard) and
  **confirmation** screens (reset stats, disconnect). Buttons can open another
  screen, run a command, or answer a question.
- Shown over the 3D view with mouse and full keyboard control (arrows/Tab,
  Enter, Esc, letter shortcuts); closed when the bot disconnects. Open with
  `.screen <name>`, `show_screen()`/`show_info()`/`confirm()` in scripts, or
  `.confirm` in a macro. New screens are added in one place (`SCREENS`).

## GUI cursor fix

- In the 3D view, an item picked up in a container used to stay stuck to the
  cursor after the server cancelled the click, the item disappeared, or the
  screen closed. Azalea ignores the server's cursor-item corrections; Basalt
  now applies them (`SetCursorItem`, the open menu's `carried_item`, and
  emptying the cursor when a screen opens/closes) and clears the view's held
  item on every screen transition. Covered by regression tests.

## DonutSMP

- **Tracking is scoped to DonutSMP.** The tracker used to add every server's
  sidebar into the totals; now it only counts bots whose server address matches
  (Settings → DonutSMP → "Only track DonutSMP", default on, match text
  "donutsmp"). Turn it off to count every server as before.
- **History, and per-window figures.** Each account records periodic samples
  (interval and retention configurable). The page gains **Profit (1h)** and
  **Profit (24h)** cards and a per-account profit **sparkline**.
- **Unexplained-change counter.** Balance changes that no chat message explains
  are counted and shown as an **Unexplained Δ** card — a hint that the server
  reworded its messages. Add your own **extra trade phrases** (money in / money
  out) in Settings → DonutSMP so trades keep being counted.
- **Alerts.** Optional toasts and a webhook (a JSON POST with a `content`
  field, so a Discord webhook URL works directly) on bot death, disconnect, or
  when an account earns nothing for too long.
- **Exposed everywhere.** New script functions (`balance`, `money_made`,
  `money_spent`, `profit`, `profit_per_hour`, `shards`, `kills`, `deaths`,
  `sidebar`) and a `money_changed` event; a `basalt-cli donut` command with
  `--csv`; and a **Export CSV** button on the page.
- **Lower overhead.** Online time is counted on keep-alives (~15 s) instead of
  on every time packet, and bots on other servers now do no tracker work at all.

## Bulk cookie import

The Cookies sign-in (app and `basalt-cli add-cookies`) now accepts several
accounts at once: one raw `Cookie` header per line, several Cookie-Editor JSON
arrays run together, or any mix separated by a line of `---` or `===`. The app
shows how many accounts it detected and signs them in one after another.

## Performance (less CPU and memory)

- **3D-view lighting cache is off until needed.** Previously every bot stored
  the 3D view's per-chunk lighting data from the moment it connected — tens of
  MB per bot — even for bots whose view was never opened. Now the cache is built
  only while a bot's 3D view is open, and freed when it closes, so bots you
  never look at use no lighting memory. A new **Settings → 3D view → Keep
  lighting cache for all bots** restores the old always-on behaviour (instant
  lighting on first open, at the cost of memory per bot). The first open of a
  bot's view may take a moment to light up when the option is off.
- **Idle bots snapshot less often.** Each bot refreshes its state snapshot 10×
  a second only while something is reading it (its 3D view / console / inventory
  is open, or a script or macro is polling it). When nothing reads a bot's view
  for a few seconds, snapshots drop to ~2.5×/second and speed back up instantly
  on the next read. Large bot counts that nobody is watching now use much less
  CPU.
- **No more per-tick settings churn.** Bots used to re-read and clone the whole
  stealth-settings block from the shared config ten times a second each; now
  they only re-read it when the settings actually change (tracked by a config
  change counter). This removes lock contention and allocation that grew with
  the number of bots. Settings edits still take effect immediately.
- **Leaner release binary.** The release profile now uses full LTO and a single
  codegen unit for a smaller, slightly faster binary.

## New account sign-in methods

Two ways to sign in to your own Microsoft account, in addition to the existing
browser login, refresh token, session ID and offline:

- **Email & password** — signs in without a browser. The email and password are
  sent only to Microsoft's own sign-in and are never stored; only the resulting
  refresh token is kept, so the account renews itself like any other Microsoft
  account afterwards. Accounts with two-step verification must use the browser
  login instead.
- **Cookies** — signs in silently from your own `login.live.com` browser
  session. Accepts a raw `Cookie` header, a Netscape cookie jar, or a
  Cookie-Editor JSON export; only the `login.live.com` cookies are used, and
  only the resulting refresh token is kept.

Both reuse the existing Microsoft account handling, so they refresh and join
servers exactly like a browser or refresh-token login.

Note: SoulFire's **TheAltening** method was intentionally not included. That
service exists to supply disposable "alt" accounts and route around server
bans, and wiring it in means replacing Mojang's session server with
TheAltening's — i.e. ban-evasion plumbing — which this build does not add.

## Player-head avatars

Every account (Accounts page) and bot (Bots list and the bot header) now shows
its player head — the skin's face with the hat overlay — next to the name. Faces
are fetched once from Mojang's public profile API and cached in the data
folder's `skins` directory. Offline accounts, and players with no custom skin,
show a neutral placeholder.

## Quality

- `cargo test --lib`: 145 tests pass (the 1.3.0 suite plus sign-in,
  bulk-cookie, DonutSMP, alerts, maintenance, custom-screen, cursor-fix and
  config-migration tests).
- `cargo clippy --bin basalt --bin basalt-cli --tests`: clean.

# Basalt

(Made With Claude)



A Minecraft: Java Edition client for **1.21.11** (protocol 774), built for
macros, scripts, automation and running many bots at once. Bots run headless
(no game window needed), and any bot can be opened in a **3D view** to see what
it sees and play it by hand: walk, look, mine, chat, open the inventory and
chests, like the normal game.

* `basalt.exe`: the desktop app
* `basalt-cli.exe`: the same engine in a terminal (for servers, scheduled tasks, scripting)

Both share the same data folder, so you can set things up in the app and run
bots from the command line.

\---

## Quick start

1. Run `basalt.exe`.
2. **Accounts** page: add an account (see below).
3. **Bots** page: tick the accounts, enter the server address, press **Launch**.
4. Click a bot to open its tabs: **View** (3D), **Console**, **Inventory**,
**World**, **Actions** and **Automation**.

Windows SmartScreen may warn about an unsigned app the first time: choose
*More info → Run anyway*.

## Look and layout

The window works at any size, from small laptop screens to large high-DPI
monitors: it opens sized to your screen, pages switch between one and two
columns, the side bar folds to icons when the window is
narrow, and long lists and forms scroll instead of being cut off.

**Settings → Appearance**:

* 9 themes (Basalt, Midnight, Graphite, Forest, Amethyst, Nether, High
contrast, Light, Light blue), and every color can be changed with a color
picker (Basalt warns when text would be hard to read)
* UI scale (0.7× to 2×), compact or comfortable spacing, corner radius, side
bar with labels or icons only

## The 3D view

The **View** tab shows the world through the bot's eyes, with the hotbar,
health, hunger, experience, chat, titles, and vanilla-style inventory and chest
screens. Click the view to take control; **Esc** gives the mouse back.

|Key|Action|
|-|-|
|Mouse|look · left click attack/mine (hold to break) · right click use/place|
|`W` `A` `S` `D`|walk · `Space` jump · `Shift` sneak · `Ctrl` sprint|
|`1`-`9`, mouse wheel|hotbar slot|
|`E`|inventory (chests, furnaces and server menus open when you use them)|
|`T` or `Enter`|chat · `/` command · `.` Basalt command|
|`Q`|drop (`Ctrl+Q` the stack) · `F` swap hands|
|`Tab`|player list|
|`F3`|debug info · `F5` camera (first person, behind, front) · `F11` view fills the window|

In screens, click slots like the game: left/right click, `Shift`+click,
hover + `1`-`9` to swap with the hotbar, `Q` to drop, double click to
collect. The toolbar above the view also has a free camera that flies around
without moving the bot.

**Textures** are read from the Minecraft client already on your computer
(official launcher, Prism, MultiMC, Modrinth, CurseForge), or downloaded once
from Mojang if you press *Download from Mojang* in **Settings → 3D view**.
Basalt doesn't ship any of Mojang's files. Without them the view still works with plain
colored blocks. Players are drawn with their default skin (like vanilla for
players whose skin isn't loaded), zombies and skeletons with their textures,
and other entities as colored boxes.

**Settings → 3D view**: render distance, field of view, FPS limit, lighting,
smooth lighting, show entities, name tags, GUI scale, mouse speed and invert
mouse.
Mouse movement in the view is sent like the real client's (in whole mouse
steps at the chosen speed).

## Accounts

|Method|What to paste|Notes|
|-|-|-|
|**Microsoft login**|nothing|Shows a code; sign in at microsoft.com/link. Basalt stores the refresh token and renews logins automatically.|
|**Refresh token**|a Microsoft OAuth refresh token (`M.C…`, `M.R3…`), one per line|*Auto-detect* tries the Nintendo Switch, Minecraft Launcher and Xbox App client IDs. Tokens from other apps need their client ID (Custom), and Azure-app tokens need the *Azure* option. Microsoft rotates refresh tokens; Basalt always saves the newest one.|
|**Session ID**|a Minecraft access token (`eyJ…`), or `name:uuid:token`|Validated with Mojang unless you tick *Don't check*. Session tokens can't be renewed and usually expire after 24 hours; the list shows the expiry.|
|**Offline**|usernames|For `online-mode=false` servers only.|

Tokens are encrypted with Windows DPAPI, so the config only works for your
Windows user on your PC. *Check all* re-validates every account; the `…` menu
on an account can copy its tokens.

## Proxies

SOCKS5, SOCKS4 and HTTP (CONNECT) proxies, with or without username/password.

* Add one at a time, or paste a list. Accepted formats:
`host:port`, `host:port:user:pass`, `user:pass@host:port`,
`socks5://user:pass@host:port`, `socks4://…`, `http://…`.
* **Test** tunnels to the *test target* (use your Minecraft server's
`host:port` to check the proxy can reach it).
* **Spread over accounts** gives every account its own proxy (round robin).
* When launching: no proxy, each account's proxy, one fixed proxy, or rotate
through all of them.
* Settings: Mojang's join check goes through the bot's proxy by default (needed
for servers with `prevent-proxy-connections`); Microsoft/Xbox logins can
optionally use it too.

## The console

Type into a bot's console (or tick **All** to send to every bot):

* `hello` → chat
* `/spawn` → server command
* `.goto 100 64 -20` → Basalt command (the prefix is configurable)
* `..hi` → sends `.hi` as chat
* `↑`/`↓` history, `Tab` completes commands

|Category|Commands|
|-|-|
|General|`.help \[cmd]` `.say <text>` `.echo <text>` `.status` `.players` `.entities \[radius]` `.clear` `.cancel`|
|Movement|`.goto x y z` / `.goto x z` / `.goto y <y>` `.near x y z \[r]` `.follow <player> \[dist]` `.stop` `.walk <dir> \[ms]` `.sprint \[ms]` `.jump` `.sneak \[on/off]` `.look <yaw> <pitch>` `.lookat x y z\|<entity>` `.turn <deg>`|
|Interaction|`.use` `.interact x y z` `.mine x y z` `.attack \[nearest\|player\|hostile\|name\|type]` `.rightclick \[...]` `.killaura \[range] \[hostile\|players\|all]` / `.killaura off` `.findblock <block> \[count] \[radius]` `.block x y z` `.respawn`|
|Inventory \& GUI|`.inv` `.slot <1-9>` `.equip <item>` `.gui` `.open x y z` `.click <slot> \[left\|right\|shift\|middle\|drop\|dropall\|double\|swap N]` `.clickitem <name> \[mode]` `.waitgui \[s]` `.close` `.drop <slot\|held\|all> \[one]` `.dropcursor`|
|Automation|`.wait <ms>` `.waitticks <n>` `.waitchat <regex> \[s]` `.macro <name>\|stop\|list` `.script <file>\|stop\|list`|
|Connection|`.reconnect` `.disconnect`|

Coordinates accept `\~` for "relative to the bot" (`.goto \~10 \~ \~-5`).
`.mine`, `.interact` and `.open` walk into reach first when the block is too
far away, and `.mine` reports it if the server didn't let the block break.

## Inventory and GUIs

The **Inventory** tab shows the bot's inventory and any open container or
server menu (chests, furnaces, "click an item" server menus) with item names,
lore and counts. You can also use the inventory and chest screens in the 3D
view. Click slots like in the game:

* left click: pick up/place (or the action chosen at the top)
* right click: right click · Shift+click: move · middle click: clone
* hover a slot and press `1`-`9` to swap with the hotbar, `F` for the offhand,
`Q` to drop (`Ctrl+Q` the whole stack)

**Take all** shift-clicks everything out of a container.

## Macros

A macro is a list of console lines with optional triggers:

* **On spawn**, **On death**, **Every N seconds**
* **On chat message** matching a regex, checked against the whole line
(`<Steve> hi`) and against the message alone (`hi`); captures are `$1`,
`$2`… (`$0` is the whole match). The bot's own messages are ignored.
* **On GUI open** with a title regex (fires once the GUI's contents arrived)

Placeholders: `{name}` `{x}` `{y}` `{z}` `{health}` `{food}` `{server}`.
Lines starting with `#` are comments; a failing line stops the macro. Macros can
repeat once, N times or until stopped, and can be limited to certain bots.

```
# reply to "!pos" in chat
.wait 500
I'm at {x} {y} {z}
```

## Scripts (Rhai)

Scripts live in the `scripts` folder and are edited on the **Scripts** page
(the full API reference is on the right of the editor). Each script runs on its
own thread, so waiting calls only pause that script.

```js
// walk to every nearby chest and empty it
for c in find\_blocks("chest", 10, 32) {
    if !goto\_reach(c.x, c.y, c.z) { continue; }
    if open\_container(c.x, c.y, c.z) {
        for it in gui\_items() { click(it.slot, "shift"); sleep(80); }
        close\_gui();
    }
}
```

Highlights: `chat()` `command()` `exec(".goto 0 64 0")` `go\_to(x,y,z)`
`goto\_near()` `goto\_reach()` `mine()` `interact()` `attack()` `follow()`
`inventory()` `equip()` `click()` `click\_item()` `gui\_items()` `gui\_title()`
`wait\_gui()` `wait\_chat(regex, ms)` `next\_event(ms)` `find\_blocks()` `block()`
`entities()` `nearest\_entity()` `players()` `bots()` `exec\_on(bot, line)`
`set\_global()` / `get\_global()` and more. (`goto` is a reserved word in Rhai,
so the pathfinding function is `go\_to`.)

Example scripts are created on first run: anti-AFK, auto eat, chat commands,
chest stealer, server menu navigation, mining.

## What servers can see (and what Basalt does about it)

A server only knows a client by what it sends. **Settings → What servers
see** shows this list with what is turned on, and **Settings → Behavior**
changes it.

Made to look like the vanilla client:

|What servers look at|What Basalt does|
|-|-|
|Client brand|Says `vanilla`, sent at the same point of login as the real client.|
|Client settings|Language, view distance (12), skin layers, main hand and "allow server listings" like vanilla's defaults (changeable).|
|Resource packs|Downloaded through the bot's proxy with vanilla's HTTP headers (`X-Minecraft-Username`, `-UUID`, `-Version`, `-Pack-Format`, user agent), hash-checked, cached, and answered in vanilla's order (accepted → downloaded → loaded) with realistic delays.|
|Server list ping|Optionally pings the server before joining, like opening the server list.|
|Head rotation|Turns take a few ticks, and every change is a whole number of mouse steps at 100% sensitivity (anti-cheats check this "GCD"). Bots aim at a random spot on the target, not its exact center.|
|Hits and clicks|Only what the crosshair is on is hit or clicked: nothing through walls, blocks on a visible face, entities within reach (3 blocks by default).|
|Attack timing|Killaura waits for the weapon to charge and varies its timing.|
|Arm swings|Swings after using items on blocks, opening chests and placing blocks, like vanilla.|
|Inventory clicks|Scripts and macros click at a person's pace (110-240 ms by default); screens are closed before walking.|
|Chat|Messages are spaced (1.1 s by default) to stay under the spam kick, in order.|
|Join timing|Bots join one at a time with varied delays (4.5 s+), back off on repeated failures and wait longer when the server says "throttled".|
|Protocol details|Handled like vanilla by Azalea: tick-end packets, "player loaded", chunk batch acknowledgements, keep-alives, teleport confirmations, signed chat for Microsoft accounts.|

What no client can hide:

* **IP address and proxy reputation**: datacenter IPs and public proxies are on
blocklists, and many accounts on one IP or subnet are easy to group. Use good
residential proxies and few accounts per IP.
* **Accounts**: new accounts, names that follow a pattern (`Bot\_1`, `Bot\_2`…),
default skins, offline names on online-mode servers.
* **Behavior**: perfectly efficient paths, identical routes and timings,
playing 24/7, many accounts doing the same thing at once, never answering
chat.
* **Movement physics**: Azalea simulates vanilla physics closely, but unusual
blocks, fluids, knockback or lag can differ slightly, and strict prediction
anti-cheats (Grim, Polar, Vulcan…) may notice.
* **Registry data**: vanilla tells the server it already has the vanilla data
pack; Basalt asks for the full data instead (rarely checked).
* **Captchas and verification**: map captchas, "click the right item" menus or
Discord verification need a person, or a script written for that server.

Playing by hand in the 3D view is real human input. Use bots only where the
server allows them.

## Command line

```
basalt-cli accounts
basalt-cli add-microsoft
basalt-cli add-refresh <token> \[--client ID] \[--azure]
basalt-cli add-session <token|name:uuid:token> \[--no-check]
basalt-cli add-offline <name>
basalt-cli add-proxy socks5://user:pass@1.2.3.4:1080
basalt-cli test-proxy 1 play.example.net:25565
basalt-cli ping play.example.net \[--proxy 1]
basalt-cli run --server play.example.net --account Steve --account Alex \\
               --proxy rotate --script anti\_afk --delay 3000
```

While `run` is active, type console lines; `@Steve .jump` targets one bot,
`:bots` lists them, `:quit` exits. `--exit-after <seconds>`, `--no-reconnect`
and `--quiet` help for unattended use. `basalt-cli help` lists everything.

## Data

Everything is stored in `%APPDATA%\\Basalt` (`config.json` and `scripts\\`).
For a portable install, create a folder named `basalt-data` next to
`basalt.exe`. `--data-dir <folder>` overrides both.

## Troubleshooting

* **"protocol … differs"** when checking a server: the server isn't running
1.21.11. It can still work if it supports several versions (ViaVersion).
* **Refresh token errors**: `invalid\_grant` means the token expired or was
revoked (sign in again); `unauthorized\_client` means it belongs to another
client ID (use Auto-detect or enter that client ID).
* **Xbox errors** (`XErr`) are explained in the message: no Xbox profile, child
account, region, banned.
* **Proxy errors** say whether the proxy refused the login, couldn't be reached
or couldn't reach the server.
* The **Logs** page has details for anything else (you can copy it).

## Building from source

Requires the Rust nightly pinned in `rust-toolchain.toml` (the protocol library
uses a few nightly features).

```
cargo build --release                                   # native
cargo build --release --target x86\_64-pc-windows-gnu    # Windows (needs mingw-w64)
cargo test --lib
```

## Credits and license

MIT licensed. Minecraft protocol, physics and pathfinding by
[Azalea](https://github.com/azalea-rs/azalea) (MIT). Icons:
[Phosphor](https://phosphoricons.com) (MIT). Not affiliated with Mojang or
Microsoft. Use bots only where the server allows them.


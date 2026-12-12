//! Headless command line mode (`basalt-cli.exe`, or `basalt.exe --cli`).
//!
//! It shares the config, accounts, proxies, macros and scripts with the
//! desktop app, so you can set things up in the UI and run bots from a
//! terminal, a scheduled task or a server.

use std::{
    collections::HashMap,
    io::{BufRead, IsTerminal, Write},
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

use anyhow::{Context, bail};
use uuid::Uuid;

use crate::{
    arg_value,
    bot::{Bot, BotManager, BotSettings, LineKind},
    config::{ConfigStore, LaunchOptions, MsClient, ProxyKind, ProxyMode},
};

const HELP: &str = "\
Basalt CLI - headless Minecraft client for macros, scripts and bots

USAGE:
    basalt-cli [--data-dir DIR] [-v] <COMMAND> [ARGS]

ACCOUNTS:
    accounts                          List saved accounts
    add-microsoft                     Sign in with Microsoft (shows a code to enter at microsoft.com/link)
    add-credentials <email> <password>
                                      Sign in to your own Microsoft account with email and password
                                      (also accepts email:password; not for two-step-verified accounts)
    add-cookies \"<cookies>\"            Sign in from your own login.live.com cookies
                                      (raw Cookie header, Netscape jar, or Cookie-Editor JSON; quote it)
    add-refresh <token> [--client ID] [--azure]
                                      Add an account from a Microsoft refresh token
                                      (client ID is detected automatically if omitted)
    add-session <token> [--no-check]  Add an account from a session ID / Minecraft access token
                                      (also accepts name:uuid:token)
    add-offline <name>                Add an offline-mode (cracked server) account
    validate <account>                Log in / check an account
    remove-account <account>          Delete an account

PROXIES:
    proxies                           List saved proxies
    add-proxy <proxy> [--type socks5|socks4|http]
                                      Add a proxy: socks5://user:pass@host:port, host:port:user:pass, ...
    test-proxy <proxy> [host:port]    Test a proxy by tunnelling to a server
    remove-proxy <proxy>              Delete a proxy

RUNNING BOTS:
    run --server <host[:port]> (--account <name> ... | --all) [options]
        --proxy <proxy|none|account|rotate>
                                      Proxy to use (a saved proxy number/name, a proxy URL,
                                      `account` = each account's own proxy, `rotate` = round robin)
        --script <file>               Run a script from the scripts folder after spawning
        --macro <name>                Run a macro after spawning
        --delay <ms>                  Delay between bot joins (default 2500)
        --no-reconnect                Don't reconnect automatically
        --no-respawn                  Don't respawn automatically
        --exit-after <seconds>        Stop everything after this long
        --quiet                       Only print chat and errors

    While running, type lines just like in the app console:
        hello            send chat
        /spawn           send a server command
        .goto 0 64 0     client command (type .help for the list)
        @Steve .jump     send a line to one bot only (default: every bot)
        :bots            list bots      :quit  stop and exit

OTHER:
    ping <host[:port]> [--proxy <proxy>]
                                      Show a server's version, players and latency
    donut [--csv [FILE]]              Show DonutSMP totals per account
                                      (--csv prints CSV, or writes it to FILE)
    alerts [--test]                   Show the Discord alert settings (--test sends a test alert)
    scripts                           List scripts in the scripts folder
    paths                             Show where data is stored
    version                           Show version information
    help                              Show this help

<account> and <proxy> can be a username/name or the number shown in the list.
";

/// Entry point. Returns the process exit code.
pub fn run(args: Vec<String>) -> i32 {
    enable_ansi();
    let verbose = args.iter().any(|a| a == "-v" || a == "--verbose");

    // strip program name and global flags
    let mut rest: Vec<String> = Vec::new();
    let mut i = 1;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "--cli" | "--nogui" | "--headless" | "-v" | "--verbose" => {}
            "--data-dir" => i += 1,
            _ if a.starts_with("--data-dir=") => {}
            _ => rest.push(a.clone()),
        }
        i += 1;
    }

    let data_dir = arg_value(&args, "--data-dir").map(std::path::PathBuf::from);
    let command = rest.first().cloned().unwrap_or_else(|| "help".into());
    if matches!(command.as_str(), "run" | "connect" | "join") {
        crate::logging::init(true, verbose);
    } else {
        crate::logging::init_quiet(verbose);
    }
    let cmd_args = rest.get(1..).map(|s| s.to_vec()).unwrap_or_default();

    if matches!(command.as_str(), "help" | "-h" | "--help") {
        print!("{HELP}");
        return 0;
    }
    if matches!(command.as_str(), "version" | "--version" | "-V") {
        println!(
            "Basalt {} for Minecraft Java {} (protocol {})",
            crate::APP_VERSION,
            crate::MC_VERSION,
            crate::PROTOCOL_VERSION
        );
        return 0;
    }

    let (store, bots) = match crate::bootstrap(data_dir) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: {e:#}");
            return 1;
        }
    };

    let result = match command.as_str() {
        "accounts" | "list-accounts" => cmd_accounts(&store),
        "add-microsoft" | "login" => cmd_add_microsoft(&store),
        "add-credentials" | "add-password" => cmd_add_credentials(&store, &cmd_args),
        "add-cookies" => cmd_add_cookies(&store, &cmd_args),
        "add-refresh" => cmd_add_refresh(&store, &cmd_args),
        "add-session" => cmd_add_session(&store, &cmd_args),
        "add-offline" => cmd_add_offline(&store, &cmd_args),
        "validate" => cmd_validate(&store, &cmd_args),
        "remove-account" => cmd_remove_account(&store, &cmd_args),
        "proxies" | "list-proxies" => cmd_proxies(&store),
        "add-proxy" => cmd_add_proxy(&store, &cmd_args),
        "test-proxy" => cmd_test_proxy(&store, &cmd_args),
        "remove-proxy" => cmd_remove_proxy(&store, &cmd_args),
        "scripts" => {
            for s in crate::script::list_scripts(&store.paths.scripts_dir) {
                println!("{s}");
            }
            Ok(())
        }
        "paths" => {
            println!("data:    {}", store.paths.data_dir.display());
            println!("config:  {}", store.paths.config_file.display());
            println!("scripts: {}", store.paths.scripts_dir.display());
            Ok(())
        }
        "donut" => cmd_donut(&store, &cmd_args),
        "alerts" => cmd_alerts(&store, &cmd_args),
        "run" | "connect" | "join" => cmd_run(&store, &bots, &cmd_args),
        "ping" => cmd_ping(&store, &cmd_args),
        other => Err(anyhow::anyhow!("unknown command `{other}` (try `help`)")),
    };
    store.save_if_dirty();
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: {e:#}");
            1
        }
    }
}

fn find_account(store: &ConfigStore, query: &str) -> anyhow::Result<Uuid> {
    store
        .read()
        .find_account(query)
        .map(|a| a.id)
        .with_context(|| format!("no account `{query}` (see `accounts`)"))
}

fn find_proxy(store: &ConfigStore, query: &str) -> Option<Uuid> {
    let cfg = store.read();
    if let Ok(n) = query.parse::<usize>()
        && n >= 1
        && let Some(p) = cfg.proxies.get(n - 1)
    {
        return Some(p.id);
    }
    cfg.proxies
        .iter()
        .find(|p| {
            p.display_name().eq_ignore_ascii_case(query)
                || format!("{}:{}", p.host, p.port) == query
        })
        .map(|p| p.id)
}

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn positional(args: &[String]) -> Vec<String> {
    // flags that take a value
    const VALUED: &[&str] = &[
        "--client",
        "--server",
        "--account",
        "--proxy",
        "--script",
        "--macro",
        "--delay",
        "--exit-after",
        "--type",
        "--file",
    ];
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if VALUED.contains(&a.as_str()) {
            i += 2;
            continue;
        }
        if a.starts_with("--") {
            i += 1;
            continue;
        }
        out.push(a.clone());
        i += 1;
    }
    out
}

fn all_values(args: &[String], name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let prefix = format!("{name}=");
    let mut i = 0;
    while i < args.len() {
        if args[i] == name {
            if let Some(v) = args.get(i + 1) {
                out.extend(
                    v.split(',')
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty()),
                );
            }
            i += 2;
            continue;
        }
        if let Some(v) = args[i].strip_prefix(&prefix) {
            out.extend(
                v.split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty()),
            );
        }
        i += 1;
    }
    out
}

// ---------------------------------------------------------------------------
// Accounts
// ---------------------------------------------------------------------------

fn cmd_accounts(store: &ConfigStore) -> anyhow::Result<()> {
    let cfg = store.read();
    if cfg.accounts.is_empty() {
        println!(
            "No accounts yet. Add one with add-microsoft, add-refresh, add-session or add-offline."
        );
        return Ok(());
    }
    println!(
        "{:>3}  {:<16}  {:<9}  {:<6}  STATUS",
        "#", "USERNAME", "TYPE", "OK"
    );
    for (i, a) in cfg.accounts.iter().enumerate() {
        let ok = match a.last_ok {
            Some(true) => "yes",
            Some(false) => "NO",
            None => "-",
        };
        println!(
            "{:>3}  {:<16}  {:<9}  {:<6}  {}",
            i + 1,
            a.username,
            a.kind.label(),
            ok,
            a.last_status.clone().unwrap_or_default()
        );
    }
    Ok(())
}

fn cmd_alerts(store: &ConfigStore, args: &[String]) -> anyhow::Result<()> {
    let a = store.read().settings.alerts.clone();
    let webhook = match crate::alerts::webhook_endpoint(&a.webhook_url) {
        Ok(_) => "set".to_owned(),
        Err(crate::alerts::SendError::NotConfigured) => "not set".to_owned(),
        Err(e) => format!("invalid ({e})"),
    };
    println!("Webhook:      {webhook}");
    let ping = crate::alerts::mention_id(&a.mention_user_id)
        .map(|id| format!("user {id}"))
        .unwrap_or_else(|| "nobody".to_owned());
    println!("Ping:         {ping}");
    println!(
        "Events:       disconnect={} kick={} death={} maintenance={}",
        a.on_disconnect, a.on_kick, a.on_death, a.on_maintenance
    );
    println!("Toasts:       {}", a.toasts);
    if flag(args, "--test") {
        println!("Sending a test alert…");
        crate::runtime::block_on(crate::alerts::send_test(store))?;
        println!("Test alert sent.");
    }
    Ok(())
}

fn cmd_donut(store: &ConfigStore, args: &[String]) -> anyhow::Result<()> {
    let data_dir = &store.paths.data_dir;
    if flag(args, "--csv") {
        let csv = crate::donut::to_csv(data_dir);
        match positional(args).first() {
            Some(file) => {
                std::fs::write(file, &csv).with_context(|| format!("writing {file}"))?;
                println!("Wrote {file}");
            }
            None => print!("{csv}"),
        }
        return Ok(());
    }
    let stats = crate::donut::snapshot(data_dir);
    if stats.is_empty() {
        println!("No DonutSMP stats yet. Run some bots on DonutSMP first.");
        return Ok(());
    }
    println!(
        "{:<16}  {:>12}  {:>12}  {:>12}  {:>12}  {:>8}",
        "USERNAME", "MONEY", "PROFIT", "PROFIT/H", "ONLINE", "SOLD"
    );
    let mut total_profit = 0.0;
    for a in stats.values() {
        total_profit += a.profit();
        println!(
            "{:<16}  {:>12}  {:>12}  {:>12}  {:>12}  {:>8}",
            truncate_name(&a.username),
            crate::donut::money(a.money.unwrap_or(0.0)),
            crate::donut::money(a.profit()),
            crate::donut::money(a.per_hour(a.profit())),
            crate::donut::duration(a.online_secs),
            crate::donut::thousands(a.items_sold),
        );
    }
    println!("Total profit: {}", crate::donut::money(total_profit));
    Ok(())
}

fn truncate_name(s: &str) -> String {
    if s.chars().count() > 16 {
        s.chars().take(15).collect::<String>() + "…"
    } else {
        s.to_owned()
    }
}

fn cmd_add_microsoft(store: &ConfigStore) -> anyhow::Result<()> {
    let client = store.read().settings.device_code_client.clone();
    let store = store.clone();
    crate::runtime::block_on(async move {
        let http = crate::auth::microsoft::http_client(None)?;
        let code = crate::auth::microsoft::start_device_code(&http, &client).await?;
        println!();
        println!("  Open:  {}", code.link_with_code());
        println!("  Code:  {}", code.user_code);
        println!();
        println!("Waiting for you to sign in (Ctrl+C to cancel)...");
        let cancel = Arc::new(AtomicBool::new(false));
        let tokens =
            crate::auth::microsoft::poll_device_code(&http, &client, &code, cancel).await?;
        let name = crate::auth::add_from_device_login(&store, &client, tokens, None).await?;
        println!("Added {name}.");
        anyhow::Ok(())
    })
}

fn cmd_add_refresh(store: &ConfigStore, args: &[String]) -> anyhow::Result<()> {
    let pos = positional(args);
    let token = pos
        .first()
        .context("usage: add-refresh <token> [--client ID] [--azure]")?;
    let client = arg_value(args, "--client").map(|id| {
        if flag(args, "--azure") {
            MsClient::azure(&id)
        } else {
            MsClient::live(&id)
        }
    });
    let name = crate::runtime::block_on(crate::auth::add_from_refresh_token(
        store, token, client, None,
    ))?;
    println!("Added {name}.");
    Ok(())
}

fn cmd_add_credentials(store: &ConfigStore, args: &[String]) -> anyhow::Result<()> {
    let pos = positional(args);
    let (email, password) = match pos.as_slice() {
        [combo] if combo.contains(':') => {
            let (e, p) = combo.split_once(':').unwrap();
            (e.to_owned(), p.to_owned())
        }
        [email, password] => (email.clone(), password.clone()),
        _ => anyhow::bail!("usage: add-credentials <email> <password>   (or email:password)"),
    };
    let name = crate::runtime::block_on(crate::auth::add_from_credentials(
        store, &email, &password, None, None,
    ))?;
    println!("Signed in as {name}.");
    Ok(())
}

fn cmd_add_cookies(store: &ConfigStore, args: &[String]) -> anyhow::Result<()> {
    let input = match arg_value(args, "--file") {
        Some(path) => {
            std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?
        }
        None => positional(args).join(" "),
    };
    let blocks = crate::auth::microsoft::split_cookie_blocks(&input);
    if blocks.is_empty() {
        anyhow::bail!(
            "usage: add-cookies \"<cookie string>\" | add-cookies --file <path.txt>"
        );
    }
    let mut added = Vec::new();
    let total = blocks.len();
    for (i, block) in blocks.iter().enumerate() {
        match crate::runtime::block_on(crate::auth::add_from_cookies(store, block, None, None)) {
            Ok(name) => {
                println!("Signed in as {name}.");
                added.push(name);
            }
            Err(e) => eprintln!("Cookies {} of {total}: {e:#}", i + 1),
        }
    }
    if added.is_empty() {
        anyhow::bail!("No accounts were added");
    }
    Ok(())
}

fn cmd_add_session(store: &ConfigStore, args: &[String]) -> anyhow::Result<()> {
    let pos = positional(args);
    let token = pos
        .first()
        .context("usage: add-session <token> [--no-check]")?;
    let name = crate::runtime::block_on(crate::auth::add_session(
        store,
        token,
        flag(args, "--no-check"),
        None,
    ))?;
    println!("Added {name}.");
    Ok(())
}

fn cmd_add_offline(store: &ConfigStore, args: &[String]) -> anyhow::Result<()> {
    let pos = positional(args);
    let name = pos.first().context("usage: add-offline <name>")?;
    let name = crate::auth::add_offline(store, name)?;
    println!("Added offline account {name}.");
    Ok(())
}

fn cmd_validate(store: &ConfigStore, args: &[String]) -> anyhow::Result<()> {
    let pos = positional(args);
    let id = find_account(store, pos.first().context("usage: validate <account>")?)?;
    let msg = crate::runtime::block_on(crate::auth::validate(store, id, None))?;
    println!("{msg}");
    Ok(())
}

fn cmd_remove_account(store: &ConfigStore, args: &[String]) -> anyhow::Result<()> {
    let pos = positional(args);
    let id = find_account(
        store,
        pos.first().context("usage: remove-account <account>")?,
    )?;
    let name = store.update(|cfg| {
        let name = cfg
            .account(id)
            .map(|a| a.username.clone())
            .unwrap_or_default();
        cfg.accounts.retain(|a| a.id != id);
        name
    });
    store.save_now()?;
    println!("Removed {name}.");
    Ok(())
}

// ---------------------------------------------------------------------------
// Proxies
// ---------------------------------------------------------------------------

fn cmd_proxies(store: &ConfigStore) -> anyhow::Result<()> {
    let cfg = store.read();
    if cfg.proxies.is_empty() {
        println!("No proxies yet. Add one with add-proxy.");
        return Ok(());
    }
    for (i, p) in cfg.proxies.iter().enumerate() {
        println!(
            "{:>3}  {:<7} {}:{}{}  {}",
            i + 1,
            p.kind.label(),
            p.host,
            p.port,
            if p.username.is_empty() { "" } else { " (auth)" },
            p.last_test.clone().unwrap_or_default()
        );
    }
    Ok(())
}

fn parse_kind(args: &[String]) -> anyhow::Result<ProxyKind> {
    Ok(
        match arg_value(args, "--type")
            .as_deref()
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            None | Some("socks5") => ProxyKind::Socks5,
            Some("socks4") => ProxyKind::Socks4,
            Some("http") | Some("https") => ProxyKind::Http,
            Some(other) => bail!("unknown proxy type `{other}`"),
        },
    )
}

fn cmd_add_proxy(store: &ConfigStore, args: &[String]) -> anyhow::Result<()> {
    let pos = positional(args);
    let line = pos
        .first()
        .context("usage: add-proxy <proxy> [--type socks5|socks4|http]")?;
    let entry = crate::proxy::parse_proxy_line(line, parse_kind(args)?)?;
    let label = entry.display_name();
    store.update(|cfg| cfg.proxies.push(entry));
    store.save_now()?;
    println!("Added {label}.");
    Ok(())
}

fn cmd_test_proxy(store: &ConfigStore, args: &[String]) -> anyhow::Result<()> {
    let pos = positional(args);
    let query = pos
        .first()
        .context("usage: test-proxy <proxy> [host:port]")?;
    let target = pos
        .get(1)
        .cloned()
        .unwrap_or_else(|| "example.com:80".into());
    let entry = match find_proxy(store, query) {
        Some(id) => store.read().proxy(id).cloned().context("proxy vanished")?,
        None => crate::proxy::parse_proxy_line(query, ProxyKind::Socks5)?,
    };
    match crate::runtime::block_on(crate::proxy::test_proxy(&entry, &target)) {
        Ok(d) => {
            println!(
                "OK: tunnel to {target} through {} took {} ms",
                entry.display_name(),
                d.as_millis()
            );
            Ok(())
        }
        Err(e) => bail!("proxy test failed: {e:#}"),
    }
}

fn cmd_remove_proxy(store: &ConfigStore, args: &[String]) -> anyhow::Result<()> {
    let pos = positional(args);
    let query = pos.first().context("usage: remove-proxy <proxy>")?;
    let id = find_proxy(store, query).with_context(|| format!("no proxy `{query}`"))?;
    store.update(|cfg| {
        cfg.proxies.retain(|p| p.id != id);
        for a in &mut cfg.accounts {
            if a.proxy == Some(id) {
                a.proxy = None;
            }
        }
    });
    store.save_now()?;
    println!("Removed.");
    Ok(())
}

fn cmd_ping(store: &ConfigStore, args: &[String]) -> anyhow::Result<()> {
    let pos = positional(args);
    let server = pos
        .first()
        .context("usage: ping <host[:port]> [--proxy <proxy>]")?;
    let proxy = match arg_value(args, "--proxy") {
        None => None,
        Some(p) => Some(match find_proxy(store, &p) {
            Some(id) => store.read().proxy(id).cloned().context("proxy vanished")?,
            None => crate::proxy::parse_proxy_line(&p, ProxyKind::Socks5)?,
        }),
    };
    let info = crate::runtime::block_on(crate::ping::ping(server, proxy.as_ref()))?;
    println!("{}", info.summary());
    Ok(())
}

// ---------------------------------------------------------------------------
// Running bots
// ---------------------------------------------------------------------------

fn cmd_run(store: &ConfigStore, bots: &Arc<BotManager>, args: &[String]) -> anyhow::Result<()> {
    let server = arg_value(args, "--server")
        .or_else(|| positional(args).first().cloned())
        .context("usage: run --server <host[:port]> --account <name> [...]")?;

    let accounts: Vec<Uuid> = if flag(args, "--all") {
        store.read().accounts.iter().map(|a| a.id).collect()
    } else {
        let names = all_values(args, "--account");
        if names.is_empty() {
            bail!("choose accounts with --account <name> (repeatable) or --all");
        }
        names
            .iter()
            .map(|n| find_account(store, n))
            .collect::<anyhow::Result<_>>()?
    };
    if accounts.is_empty() {
        bail!("there are no accounts to run");
    }

    let mut opts = LaunchOptions {
        server: server.clone(),
        auto_reconnect: !flag(args, "--no-reconnect"),
        auto_respawn: !flag(args, "--no-respawn"),
        join_delay_ms: arg_value(args, "--delay")
            .map(|d| d.parse())
            .transpose()?
            .unwrap_or(2500),
        reconnect_delay_secs: 5,
        proxy_mode: ProxyMode::AccountDefault,
        fixed_proxy: None,
        spawn_macro: None,
        spawn_script: arg_value(args, "--script"),
    };
    if let Some(name) = arg_value(args, "--macro") {
        opts.spawn_macro = Some(
            store
                .read()
                .macro_by_name(&name)
                .map(|m| m.id)
                .with_context(|| format!("no macro named `{name}`"))?,
        );
    }
    if let Some(script) = &opts.spawn_script {
        crate::script::resolve_script_path(&store.paths.scripts_dir, script)?;
    }
    match arg_value(args, "--proxy").as_deref() {
        None | Some("account") => {}
        Some("none") | Some("off") => opts.proxy_mode = ProxyMode::None,
        Some("rotate") | Some("round-robin") => opts.proxy_mode = ProxyMode::RoundRobin,
        Some(p) => {
            let id = match find_proxy(store, p) {
                Some(id) => id,
                None => {
                    // a proxy URL: reuse the saved one with the same details, or save it
                    let entry = crate::proxy::parse_proxy_line(p, ProxyKind::Socks5)?;
                    let existing = store
                        .read()
                        .proxies
                        .iter()
                        .find(|x| {
                            x.kind == entry.kind
                                && x.host == entry.host
                                && x.port == entry.port
                                && x.username == entry.username
                                && x.password == entry.password
                        })
                        .map(|x| x.id);
                    match existing {
                        Some(id) => id,
                        None => {
                            let id = entry.id;
                            store.update(|cfg| cfg.proxies.push(entry));
                            id
                        }
                    }
                }
            };
            opts.proxy_mode = ProxyMode::Fixed;
            opts.fixed_proxy = Some(id);
        }
    }

    let quiet = flag(args, "--quiet");
    let exit_after = arg_value(args, "--exit-after")
        .map(|s| s.parse::<f64>())
        .transpose()
        .context("--exit-after takes seconds")?
        .map(Duration::from_secs_f64);

    // launch (sequentially with the join delay, but on this thread so the
    // console starts printing immediately)
    let launch_bots = bots.clone();
    let launch_opts = opts.clone();
    std::thread::spawn(move || {
        for (i, account) in accounts.into_iter().enumerate() {
            if i > 0 && launch_opts.join_delay_ms > 0 {
                std::thread::sleep(Duration::from_millis(launch_opts.join_delay_ms));
            }
            let settings = BotSettings {
                server: launch_opts.server.trim().to_owned(),
                proxy: launch_bots.pick_proxy(account, &launch_opts),
                auto_reconnect: launch_opts.auto_reconnect,
                reconnect_delay_secs: launch_opts.reconnect_delay_secs,
                auto_respawn: launch_opts.auto_respawn,
                spawn_macro: launch_opts.spawn_macro,
                spawn_script: launch_opts.spawn_script.clone(),
            };
            if let Err(e) = launch_bots.spawn(account, settings) {
                eprintln!("error: {e:#}");
            }
        }
    });

    // stdin reader
    let (line_tx, line_rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            if line_tx.send(line).is_err() {
                break;
            }
        }
    });

    let started = Instant::now();
    let color = std::io::stdout().is_terminal();
    let mut seen: HashMap<u64, u64> = HashMap::new();
    let mut quit = false;
    let mut had_bots = false;
    println!("Connecting to {server}... (type :quit to exit, .help for commands)");
    loop {
        // input
        while let Ok(line) = line_rx.try_recv() {
            let line = line.trim().to_owned();
            if line.is_empty() {
                continue;
            }
            match line.as_str() {
                ":quit" | ":q" | ":exit" => quit = true,
                ":bots" => {
                    for b in bots.bots() {
                        println!("  {:<16} {}", b.username(), b.status().label());
                    }
                }
                _ => dispatch(bots, &line),
            }
        }
        // output
        let current = bots.bots();
        if !current.is_empty() {
            had_bots = true;
        }
        let multi = current.len() > 1;
        for bot in &current {
            print_new_lines(bot, &mut seen, multi, color, quiet);
        }
        let _ = std::io::stdout().flush();

        if quit {
            break;
        }
        if exit_after.is_some_and(|d| started.elapsed() >= d) {
            println!("Exiting after {:.0}s.", started.elapsed().as_secs_f64());
            break;
        }
        // everything stopped for good (no reconnect)
        if had_bots
            && started.elapsed() > Duration::from_secs(2)
            && current.iter().all(|b| {
                matches!(
                    b.status(),
                    crate::bot::BotStatus::Stopped | crate::bot::BotStatus::Disconnected { .. }
                )
            })
            && !opts.auto_reconnect
        {
            println!("All bots disconnected.");
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    crate::script::stop_all();
    crate::maintenance::stop();
    bots.remove_all();
    // give the bot threads a moment to say goodbye
    std::thread::sleep(Duration::from_millis(300));
    for bot in bots.bots() {
        print_new_lines(&bot, &mut seen, true, color, quiet);
    }
    Ok(())
}

/// Send a console line to every bot, or to one with `@name line`.
fn dispatch(bots: &Arc<BotManager>, line: &str) {
    if let Some(rest) = line.strip_prefix('@') {
        let (target, text) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let text = text.trim();
        if text.is_empty() {
            eprintln!("usage: @name <line>   or   @all <line>");
            return;
        }
        if target.eq_ignore_ascii_case("all") {
            for b in bots.bots() {
                b.submit_line(text);
            }
            return;
        }
        match bots.find_by_name(target) {
            Some(b) => b.submit_line(text),
            None => eprintln!("no bot named {target}"),
        }
        return;
    }
    let all = bots.bots();
    if all.is_empty() {
        eprintln!("no bots are running yet");
    }
    for b in all {
        b.submit_line(line);
    }
}

fn print_new_lines(
    bot: &Arc<Bot>,
    seen: &mut HashMap<u64, u64>,
    multi: bool,
    color: bool,
    quiet: bool,
) {
    let rev = bot.console_rev();
    let last = seen.get(&bot.id).copied().unwrap_or(0);
    if rev == last {
        return;
    }
    let new = (rev - last) as usize;
    seen.insert(bot.id, rev);
    let lines = bot.console_tail(new);
    let name = bot.username();
    let mut out = std::io::stdout().lock();
    for line in lines {
        if quiet
            && !matches!(
                line.kind,
                LineKind::Chat | LineKind::Error | LineKind::Warning | LineKind::Script
            )
        {
            continue;
        }
        let prefix = if multi {
            format!("[{name}] ")
        } else {
            String::new()
        };
        let marker = match line.kind {
            LineKind::Input => "> ",
            LineKind::Error => "! ",
            LineKind::Warning => "* ",
            _ => "",
        };
        let text = if color {
            line.text.to_ansi()
        } else {
            line.text.to_plain()
        };
        let _ = writeln!(out, "{} {prefix}{marker}{text}", line.time);
    }
}

/// Turn on ANSI colors in the Windows console.
fn enable_ansi() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{
            ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_OUTPUT_HANDLE,
            SetConsoleMode,
        };
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        if GetConsoleMode(handle, &mut mode) != 0 {
            SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
        }
    }
}

/// When the GUI build is started with `--cli` from a terminal, attach to that
/// terminal so output is visible.
#[cfg(windows)]
pub fn attach_console() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

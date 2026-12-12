//! Example scripts and macros created on first run.

use uuid::Uuid;

use crate::config::{ConfigStore, MacroDef, Repeat, Trigger};

pub const EXAMPLE_SCRIPTS: &[(&str, &str)] = &[
    (
        "anti_afk.rhai",
        r#"// Anti-AFK: look around and jump every few seconds so servers don't kick you.
log("Anti-AFK running. Stop it from the Scripts page or with .script stop");
loop {
    if is_online() {
        look(random(-180, 180), random(-20, 20));
        jump();
        if random(0, 3) == 0 {
            walk("forward", 400);
            walk("back", 400);
        }
    }
    sleep(random(4000, 8000));
}
"#,
    ),
    (
        "auto_eat.rhai",
        r#"// Auto eat: when hungry, hold food and eat it.
let foods = ["cooked_beef", "cooked_porkchop", "bread", "golden_carrot", "cooked_chicken",
             "cooked_mutton", "baked_potato", "carrot", "apple", "cooked_cod", "cooked_salmon"];
loop {
    if is_online() && food() <= 14 && !gui_open() {
        let ate = false;
        for f in foods {
            if equip(f) {
                log(`Eating ${f} (food ${food()})`);
                use_item();
                sleep(2000);
                ate = true;
                break;
            }
        }
        if !ate {
            log("Hungry, but there's no food in the inventory");
            sleep(30000);
        }
    }
    sleep(1000);
}
"#,
    ),
    (
        "chat_commands.rhai",
        r#"// Chat commands: other players can control the bot through chat.
//   !pos          -> says where the bot is
//   !come         -> walks to the player who asked
//   !follow       -> follows the player who asked
//   !stop         -> stops moving
let owner = "";   // set to your name to only accept commands from you
log("Listening for !pos, !come, !follow and !stop");
loop {
    let ev = next_event(1000);
    if ev == () || ev.type != "chat" { continue; }
    let who = ev.sender;
    if who == () || who == username() { continue; }
    if owner != "" && who != owner { continue; }
    let msg = ev.content;
    msg.trim();   // Rhai trims strings in place
    if msg == "!pos" {
        let p = block_pos();
        chat(`I'm at ${p.x} ${p.y} ${p.z} in ${dimension()}`);
    } else if msg == "!come" {
        let target = nearest_entity(who);
        if target == () {
            chat(`I can't see you, ${who}`);
        } else {
            chat("On my way!");
            goto_near(target.x, target.y, target.z, 2);
        }
    } else if msg == "!follow" {
        follow(who);
        chat(`Following ${who}`);
    } else if msg == "!stop" {
        stop();
        chat("Stopped");
    }
}
"#,
    ),
    (
        "chest_stealer.rhai",
        r#"// Chest stealer: walks to nearby chests, opens them and shift-clicks everything out.
let chests = find_blocks("chest", 10, 32);
if chests.len() == 0 {
    log("No chests nearby");
    return;
}
for c in chests {
    log(`Chest at ${c.x} ${c.y} ${c.z}`);
    if !goto_reach(c.x, c.y, c.z) { continue; }
    if !open_container(c.x, c.y, c.z) { continue; }
    let size = gui_size();
    for slot in 0..size {
        if slot_item(slot) != () {
            click(slot, "shift");
            sleep(80);
        }
    }
    close_gui();
    sleep(300);
}
log("Done");
"#,
    ),
    (
        "server_menu.rhai",
        r#"// Server GUI navigation: open a server menu and click an item by its name.
// Change these to match your server.
let open_command = "menu";      // e.g. "menu", "servers", "warp"
let item_to_click = "Survival"; // part of the item's display name

command(open_command);
if !wait_gui(5000) {
    log("No menu opened");
    return;
}
log(`Opened: ${gui_title()}`);
for item in gui_items() {
    print(`  slot ${item.slot}: ${item.name} x${item.count}`);
}
if click_item(item_to_click) {
    log(`Clicked ${item_to_click}`);
} else {
    log(`Couldn't find an item named ${item_to_click}`);
}
"#,
    ),
    (
        "mine_nearby.rhai",
        r#"// Mine the nearest blocks of a type (searches loaded chunks).
let target = "coal_ore";
let count = 0;
loop {
    let found = find_blocks(target, 1, 48);
    if found.len() == 0 {
        log(`No more ${target} nearby. Mined ${count}.`);
        break;
    }
    let b = found[0];
    if goto_reach(b.x, b.y, b.z) && mine(b.x, b.y, b.z) {
        count += 1;
        log(`Mined ${target} #${count}`);
    } else {
        log("Couldn't reach it, trying again");
        sleep(500);
    }
}
"#,
    ),
];

/// Write the example scripts if the scripts folder is empty, and add the
/// example macros on the very first run.
pub fn install_defaults(store: &ConfigStore, first_run: bool) {
    let dir = &store.paths.scripts_dir;
    let empty = std::fs::read_dir(dir)
        .map(|mut d| d.next().is_none())
        .unwrap_or(true);
    if empty {
        for (name, body) in EXAMPLE_SCRIPTS {
            let _ = std::fs::write(dir.join(name), body);
        }
    }
    if first_run && store.read().macros.is_empty() {
        store.update(|cfg| {
            cfg.macros.push(MacroDef {
                id: Uuid::new_v4(),
                name: "Login".into(),
                enabled: false,
                body: "# Log in on cracked servers that use AuthMe/LoginSecurity\n.wait 1000\n/login changeme\n".into(),
                triggers: vec![Trigger::Spawn],
                repeat: Repeat::Once,
                bot_filter: String::new(),
            });
            cfg.macros.push(MacroDef {
                id: Uuid::new_v4(),
                name: "Anti AFK".into(),
                enabled: false,
                body: ".turn 90\n.jump\n.wait 500\n.walk forward 300\n".into(),
                triggers: vec![Trigger::Interval { seconds: 45.0 }],
                repeat: Repeat::Once,
                bot_filter: String::new(),
            });
            cfg.macros.push(MacroDef {
                id: Uuid::new_v4(),
                name: "Greeter".into(),
                enabled: false,
                body: "# $1 is the first regex capture\n.wait 800\nWelcome $1!\n".into(),
                triggers: vec![Trigger::Chat {
                    pattern: r"^(\w+) joined the game$".into(),
                }],
                repeat: Repeat::Once,
                bot_filter: String::new(),
            });
            cfg.macros.push(MacroDef {
                id: Uuid::new_v4(),
                name: "Open menu".into(),
                enabled: true,
                body: "# Run a server command that opens a GUI, then click an item by name\n/menu\n.waitgui 5\n.clickitem Survival\n".into(),
                triggers: vec![],
                repeat: Repeat::Once,
                bot_filter: String::new(),
            });
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn example_scripts_compile() {
        for (name, body) in super::EXAMPLE_SCRIPTS {
            if let Err(e) = crate::script::check_syntax(body) {
                panic!("{name}: {e}");
            }
        }
    }
}

//! Boss bar progress for the player who started a task (wasm only, the host owns the bars).
//!
//! Bars live in a thread local because host resources stay inside the single wasm thread. A bar
//! is taken out of the map while it is being updated, so two overlapping updates never create a
//! second bar, and a `hide` during an update drops the bar when the update ends.

use std::{cell::RefCell, collections::BTreeMap};

use pumpkin_plugin_api::{
    Server, TextComponent,
    boss_bar::{BossBar, BossBarColor, BossBarDivision},
    uuid::Uuid,
};

use crate::{
    config::BarColor,
    lang::{Lang, Msg},
    task::Starter,
};

struct Bar {
    bar: BossBar,
    owner: (u64, u64),
    /// The owner was online at the last update. A player who rejoined lost the bar on their
    /// client while the host still lists them, so the bar is sent again.
    shown: bool,
    color: BarColor,
}

const fn host_color(color: BarColor) -> BossBarColor {
    match color {
        BarColor::Pink => BossBarColor::Pink,
        BarColor::Blue => BossBarColor::Blue,
        BarColor::Red => BossBarColor::Red,
        BarColor::Green => BossBarColor::Green,
        BarColor::Yellow => BossBarColor::Yellow,
        BarColor::Purple => BossBarColor::Purple,
        BarColor::White => BossBarColor::White,
    }
}

enum Slot {
    Ready(Bar),
    /// Taken out by a running update.
    Busy,
}

#[derive(Default)]
struct Bars {
    slots: BTreeMap<String, Slot>,
    /// Bumped by `hide`, so an update that was running meanwhile drops its bar.
    epochs: BTreeMap<String, u64>,
}

thread_local! {
    static BARS: RefCell<Bars> = RefCell::new(Bars::default());
}

/// Shows or updates the bar of `world` for the starter. `fraction` is 0..=1.
pub async fn show(
    server: &Server,
    world: &str,
    starter: Starter,
    fraction: f32,
    title: &Msg,
    color: BarColor,
) {
    let Some(owner) = starter else {
        return;
    };
    let taken = BARS.with_borrow_mut(|b| {
        let epoch = b.epochs.get(world).copied().unwrap_or(0);
        match b.slots.insert(world.to_string(), Slot::Busy) {
            Some(Slot::Busy) => None,
            Some(Slot::Ready(bar)) => Some((Some(bar), epoch)),
            None => Some((None, epoch)),
        }
    });
    let Some((bar, epoch)) = taken else {
        return; // another update is running
    };
    // Puts the bar back (or drops it after a `hide`) also when this update is cut short, so the
    // slot never stays busy.
    let mut slot = Taken {
        world: world.to_string(),
        epoch,
        bar: None,
    };
    // A new starter gets a new bar; dropping the old one removes it from the old starter.
    let bar = slot.bar.insert(match bar {
        Some(bar) if bar.owner == owner => bar,
        _ => Bar {
            bar: BossBar::new(
                TextComponent::text("ChunkLoader"),
                host_color(color),
                BossBarDivision::NoDivision,
            ),
            owner,
            shown: false,
            color,
        },
    });
    let player = || {
        server.get_player_by_uuid(Uuid {
            high: owner.0,
            low: owner.1,
        })
    };
    match player() {
        None => bar.shown = false,
        Some(p) => {
            let p_locale = p.get_locale();
            let lang = Lang::from_locale(&p_locale);
            bar.bar
                .set_title(TextComponent::text(&title.render(lang)))
                .await;
            bar.bar.set_health(fraction.clamp(0.0, 1.0)).await;
            if bar.color != color {
                bar.bar.set_color(host_color(color)).await;
                bar.color = color;
            }
            if !bar.shown {
                // Sent after title and health so the client gets the current state at once.
                if let Some(old) = player() {
                    bar.bar.remove_player(old).await;
                }
                bar.bar.add_player(p).await;
                bar.shown = true;
            }
        }
    }
}

struct Taken {
    world: String,
    epoch: u64,
    bar: Option<Bar>,
}

impl Drop for Taken {
    fn drop(&mut self) {
        let bar = self.bar.take();
        BARS.with_borrow_mut(|b| match bar {
            Some(bar) if b.epochs.get(&self.world).copied().unwrap_or(0) == self.epoch => {
                b.slots.insert(self.world.clone(), Slot::Ready(bar));
            }
            _ => {
                b.slots.remove(&self.world);
            }
        });
    }
}

/// Removes the bar of `world` (task finished, paused or cancelled).
pub fn hide(world: &str) {
    let dropped = BARS.with_borrow_mut(|b| {
        *b.epochs.entry(world.to_string()).or_insert(0) += 1;
        match b.slots.remove(world) {
            Some(Slot::Busy) => {
                // The running update drops it; keep it marked so no new bar starts meanwhile.
                b.slots.insert(world.to_string(), Slot::Busy);
                None
            }
            Some(Slot::Ready(bar)) => Some(bar),
            None => None,
        }
    });
    // Dropping the host resource removes the bar from every player.
    drop(dropped);
}

//! Update check glue (wasm only): asks GitHub after load and once a day, logs a newer release and
//! tells players with `chunkloader:update` (default operators), now and when they join.

use pumpkin_plugin_api::{
    Server, TextComponent,
    events::{EventHandler, EventRef},
    host::event::PlayerJoinEvent,
    host::player::Player,
};

use crate::{
    http,
    lang::Lang,
    task,
    update::{self, API_HOST, LATEST_PATH, PERMISSION},
};

/// First check about 10 seconds after load, then once a day (in ticks).
pub const FIRST_DELAY_TICKS: u64 = 200;
pub const PERIOD_TICKS: u64 = 20 * 60 * 60 * 24;

/// Asks GitHub for the latest release. `Ok(None)`: this version is current (or nothing is
/// published yet).
pub async fn fetch() -> Result<Option<update::Release>, String> {
    let agent = concat!("ChunkLoader/", env!("CARGO_PKG_VERSION"));
    let (status, body) = http::get(
        API_HOST,
        LATEST_PATH,
        &[
            ("user-agent", agent),
            ("accept", "application/vnd.github+json"),
        ],
    )
    .await?;
    match status {
        200 => Ok(update::newer_release(
            &String::from_utf8_lossy(&body),
            env!("CARGO_PKG_VERSION"),
        )),
        404 => Ok(None),
        other => Err(format!("HTTP {other}")),
    }
}

/// The scheduled check. Failures (rate limit, no network, no `http.outbound`) are retried
/// with the next run.
pub async fn check(server: Server) {
    if !task::config().update_check {
        return;
    }
    let found = match fetch().await {
        Ok(found) => found,
        Err(e) => {
            tracing::debug!("[ChunkLoader] update check failed: {e}");
            return;
        }
    };
    if update::record(found) {
        announce(&server).await;
    }
}

/// Logs the known newer release and tells online players with the permission.
pub async fn announce(server: &Server) {
    let Some(release) = update::latest() else {
        return;
    };
    let line = update::notice(&release);
    tracing::info!("{}", line.render(task::log_lang()));
    for player in server.get_all_players() {
        tell(&player, &release).await;
    }
}

async fn tell(player: &Player, release: &update::Release) {
    if player.has_permission(PERMISSION.to_string()).await {
        let lang = Lang::from_locale(&player.get_locale());
        let text = update::notice(release).render(lang);
        player.send_system_message(TextComponent::text(&text), false);
    }
}

/// Tells joining players with the permission about a newer release.
pub struct JoinNotice;

impl EventHandler<PlayerJoinEvent> for JoinNotice {
    async fn handle(&self, _server: Server, event: EventRef<'_, PlayerJoinEvent>) {
        let Some(release) = update::latest() else {
            return;
        };
        if let Ok(join) = event.get() {
            tell(&join.player, &release).await;
        }
    }
}

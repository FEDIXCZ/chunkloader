//! Plugin entry point.

use pumpkin_plugin_api::{
    Context, Plugin, PluginMetadata, Result,
    host::event::EventPriority,
    host::permission::{Permission, PermissionDefault, PermissionLevel},
    permissions::{FS_READ_DATA, FS_WRITE_DATA, HTTP_OUTBOUND},
    register_plugin, scheduler,
};

use crate::{commands, msg, task, update, updater};

struct ChunkLoader;

impl Plugin for ChunkLoader {
    fn new() -> Self {
        Self
    }

    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            name: "chunkloader".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            authors: Vec::new(),
            description: "Pre-generates chunks, modelled on the Chunky plugin (GPL-3.0-or-later)"
                .into(),
            dependencies: Vec::new(),
            permissions: vec![
                FS_READ_DATA.into(),
                FS_WRITE_DATA.into(),
                HTTP_OUTBOUND.into(),
            ],
        }
    }

    async fn on_load(&self, context: Context) -> Result<()> {
        context.register_permission(&Permission {
            node: commands::PERMISSION.into(),
            description: "Use the /chunkloader command".into(),
            default: PermissionDefault::Op(PermissionLevel::Two),
            children: Vec::new(),
        })?;
        context
            .register_command(commands::build(), commands::PERMISSION.into())
            .await;
        context.register_permission(&Permission {
            node: update::PERMISSION.into(),
            description: "Get a notice when a new ChunkLoader version is out".into(),
            default: PermissionDefault::Op(PermissionLevel::Two),
            children: Vec::new(),
        })?;
        context.register_event_handler(updater::JoinNotice, EventPriority::Normal, false);
        scheduler::schedule_repeating_task(
            updater::FIRST_DELAY_TICKS,
            updater::PERIOD_TICKS,
            updater::check,
        );

        task::init();
        task::reload_config();
        let loaded = task::load_saved();
        if loaded > 0 {
            let line = if task::config().continue_on_restart {
                msg!("[ChunkLoader] Resumed {0} saved task(s).", loaded)
            } else {
                msg!(
                    "[ChunkLoader] Loaded {0} saved task(s). Use /chunkloader continue to resume them.",
                    loaded
                )
            };
            tracing::info!("{}", line.render(task::log_lang()));
        }
        Ok(())
    }

    async fn on_unload(&self, _context: Context) -> Result<()> {
        task::shutdown();
        Ok(())
    }
}

register_plugin!(ChunkLoader);

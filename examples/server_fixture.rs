//! Disposable-world fixture. Never install this plugin on a player's server.
#![cfg(target_family = "wasm")]

use pumpkin_plugin_api::{
    Context, Plugin, PluginMetadata, Result, Server, TextComponent,
    command::{Command, CommandError, CommandNode, CommandSender, ConsumedArgs},
    commands::CommandHandler,
    register_plugin,
};

struct Fixture;

#[derive(Clone, Copy)]
enum Action {
    Seed,
    Hold,
    Count,
    Release,
    Report,
}

impl CommandHandler for Action {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        _args: ConsumedArgs,
    ) -> std::result::Result<i32, CommandError> {
        let fail = |message: &str| CommandError::CommandFailed(TextComponent::text(message));
        let world = server
            .get_world_by_name("world")
            .ok_or_else(|| fail("Missing fixture world"))?;
        match self {
            Self::Seed => {
                for x in 499..=501 {
                    for z in 499..=501 {
                        world.set_chunk_force_loaded(x, z, true);
                        world
                            .load_chunk(x, z, true)
                            .await
                            .ok_or_else(|| fail("Fixture load failed"))?;
                    }
                }
                // Controls lie outside the trim region and are not held loaded.
                for z in 499..=501 {
                    world
                        .load_chunk(503, z, true)
                        .await
                        .ok_or_else(|| fail("Control load failed"))?;
                }
                sender.send_message(TextComponent::text(
                    "TRIM_FIXTURE seeded 9 chunks; held loaded",
                ));
            }
            // Force-loading is not saved, so the test holds the 9 chunks again after a restart.
            Self::Hold => {
                for x in 499..=501 {
                    for z in 499..=501 {
                        world.set_chunk_force_loaded(x, z, true);
                        world
                            .load_chunk(x, z, false)
                            .await
                            .ok_or_else(|| fail("Held chunk is missing"))?;
                    }
                }
                sender.send_message(TextComponent::text("TRIM_FIXTURE holding 9 chunks"));
            }
            Self::Count => {
                let mut generated = 0;
                for x in 499..=501 {
                    for z in 499..=501 {
                        if world.is_chunk_generated(x, z).await {
                            generated += 1;
                        }
                    }
                }
                sender.send_message(TextComponent::text(&format!(
                    "TRIM_FIXTURE held generated={generated}"
                )));
            }
            Self::Release => {
                for x in 499..=501 {
                    for z in 499..=501 {
                        world.set_chunk_force_loaded(x, z, false);
                    }
                }
                sender.send_message(TextComponent::text("TRIM_FIXTURE released 9 chunks"));
            }
            Self::Report => {
                let mut preserved = 0;
                let mut deleted = 0;
                let mut unexpected = 0;
                let mut loaded = 0;
                for x in 499..=501 {
                    for z in 499..=501 {
                        if world.is_chunk_loaded(x, z) {
                            loaded += 1;
                        }
                        if world.is_chunk_generated(x, z).await {
                            unexpected += 1;
                        } else {
                            deleted += 1;
                        }
                    }
                }
                for z in 499..=501 {
                    if world.is_chunk_generated(503, z).await {
                        preserved += 1;
                    } else {
                        unexpected += 1;
                    }
                }
                sender.send_message(TextComponent::text(&format!(
                    "TRIM_FIXTURE result deleted={deleted} preserved={preserved} unexpected={unexpected} loaded={loaded}"
                )));
            }
        }
        Ok(1)
    }
}

impl Plugin for Fixture {
    fn new() -> Self {
        Self
    }

    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            name: "trim-fixture".into(),
            version: "0.1.0".into(),
            authors: Vec::new(),
            description: "ChunkLoader disposable-world integration test fixture".into(),
            dependencies: Vec::new(),
            permissions: Vec::new(),
        }
    }

    async fn on_load(&self, context: Context) -> Result<()> {
        let command = Command::new(&["trimfixture".into()], "Disposable-world test fixture")
            .then(CommandNode::literal("seed").execute(Action::Seed))
            .then(CommandNode::literal("hold").execute(Action::Hold))
            .then(CommandNode::literal("count").execute(Action::Count))
            .then(CommandNode::literal("release").execute(Action::Release))
            .then(CommandNode::literal("report").execute(Action::Report));
        context
            .register_command(command, "minecraft:command.op".into())
            .await;
        Ok(())
    }
}

register_plugin!(Fixture);

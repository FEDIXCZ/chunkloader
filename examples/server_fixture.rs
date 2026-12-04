//! Disposable-world fixture. Never install this plugin on a player's server.
#![cfg(target_family = "wasm")]

use pumpkin_plugin_api_v0_2::{
    Context, Plugin, PluginMetadata, Result, Server, TextComponent,
    command::{Command, CommandError, CommandNode, CommandSender, ConsumedArgs},
    commands::CommandHandler,
    register_plugin,
};

struct Fixture;

#[derive(Clone, Copy)]
enum Action {
    Seed,
    Raise,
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
                        let chunk = world
                            .load_chunk(x, z, true)
                            .await
                            .ok_or_else(|| fail("Fixture load failed"))?;
                        chunk.set_inhabited_time(if (x, z) == (499, 499) { 10001 } else { 5 });
                    }
                }
                sender.send_message(TextComponent::text(
                    "TRIM_FIXTURE seeded 9 chunks; held loaded",
                ));
            }
            Self::Raise => {
                let chunk = world
                    .load_chunk(500, 500, false)
                    .await
                    .ok_or_else(|| fail("Fixture chunk disappeared"))?;
                chunk.set_inhabited_time(10001);
                sender.send_message(TextComponent::text(
                    "TRIM_FIXTURE raised 500,500 above 10000 while queued",
                ));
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
                        let exists = world.is_chunk_generated(x, z).await;
                        if world.is_chunk_loaded(x, z) {
                            loaded += 1;
                        }
                        if (x, z) == (499, 499) || (x, z) == (500, 500) {
                            if exists {
                                preserved += 1;
                            } else {
                                unexpected += 1;
                            }
                        } else if exists {
                            unexpected += 1;
                        } else {
                            deleted += 1;
                        }
                    }
                }
                sender.send_message(TextComponent::text(&format!(
                    "TRIM_FIXTURE result preserved={preserved} deleted={deleted} unexpected={unexpected} loaded={loaded}"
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
            .then(CommandNode::literal("raise").execute(Action::Raise))
            .then(CommandNode::literal("release").execute(Action::Release))
            .then(CommandNode::literal("report").execute(Action::Report));
        context.register_command(command, "minecraft:command.op");
        Ok(())
    }
}

register_plugin!(Fixture);

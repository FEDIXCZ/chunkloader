//! The `/chunkloader` command tree.

use pumpkin_plugin_api_v0_2::{
    Server, TextComponent,
    command::{
        Arg, ArgumentType, Command, CommandError, CommandNode, CommandSender, ConsumedArgs,
        StringType,
    },
    commands::CommandHandler,
    host::command::Number,
};

use crate::{
    help,
    iterator::{Pattern, parse_pattern_args},
    model::{MAX_RADIUS_BLOCKS, Selection, TaskKind, TrimSpec, check_border, check_radius},
    shape::Shape,
    task::{self, Action, CONSOLE_KEY, Starter},
};

pub const PERMISSION: &str = "chunkloader:command";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Not given: outside.
    Default,
    Inside,
    Outside,
}

/// Where in the `trim` argument chain a handler sits.
#[derive(Clone, Copy)]
struct TrimArgs {
    /// Same meaning as `Kind::Start`.
    depth: u8,
    mode: Mode,
    inhabited: bool,
}

#[derive(Clone, Copy)]
enum Kind {
    /// `start` with the first `n` of: world, shape, centerX centerZ (counts as 4), radius (5), radiusZ (6)
    Start(u8),
    Trim(TrimArgs),
    /// `pause|continue|cancel`; `true` when a world argument is present.
    Pause(bool),
    Continue(bool),
    Cancel(bool),
    Confirm,
    Progress,
    World,
    Center(bool),
    Radius(bool),
    Corners,
    Shape,
    /// `pattern <name>`; `true` when a value argument is present.
    Pattern(bool),
    Spawn,
    WorldBorder,
    Reload,
    Quiet,
    Silent,
    Limit,
    /// `help`; `true` when a page argument is present.
    Help(bool),
}

struct Handler(Kind);

fn fail(msg: impl AsRef<str>) -> CommandError {
    CommandError::CommandFailed(TextComponent::text(msg.as_ref()))
}

fn say(sender: &CommandSender, msg: impl AsRef<str>) {
    sender.send_message(TextComponent::text(msg.as_ref()));
}

fn text_arg(args: &ConsumedArgs, key: &str) -> Result<String, CommandError> {
    match args.get_value(key) {
        Arg::Simple(s) | Arg::Msg(s) => Ok(s),
        _ => Err(fail(format!("Missing argument '{key}'."))),
    }
}

fn int_arg(args: &ConsumedArgs, key: &str) -> Result<i32, CommandError> {
    match args.get_value(key) {
        Arg::Num(Ok(Number::Int32(v))) => Ok(v),
        Arg::Num(Ok(Number::Int64(v))) => i32::try_from(v).map_err(|_| fail("Number too large.")),
        _ => Err(fail(format!("Missing or invalid number '{key}'."))),
    }
}

fn parse<T: std::str::FromStr<Err = String>>(s: &str) -> Result<T, CommandError> {
    s.parse().map_err(fail)
}

/// Selection key and progress target of the sender: a player's UUID, else the console.
fn who(sender: &CommandSender) -> (String, Starter) {
    sender.as_player().map_or_else(
        || (CONSOLE_KEY.to_string(), None),
        |p| {
            let id = p.get_id();
            (id.to_string(), Some((id.high, id.low)))
        },
    )
}

/// The world a command applies to: the selection, else the sender's world, else the first world.
fn resolve_world(
    server: &Server,
    sender: &CommandSender,
    key: &str,
) -> Result<String, CommandError> {
    if let Some(w) = task::selection(key).world {
        return Ok(w);
    }
    if let Some(w) = sender.world() {
        return Ok(w.get_name());
    }
    server
        .get_all_worlds()
        .first()
        .map(|w| w.get_name())
        .ok_or_else(|| fail("No worlds are loaded."))
}

fn require_world(server: &Server, name: &str) -> Result<(), CommandError> {
    server
        .get_world_by_name(name)
        .map(|_| ())
        .ok_or_else(|| fail(format!("World '{name}' not found.")))
}

/// Applies the leading `start`/`trim` arguments to the sender's selection.
fn apply_selection_args(
    key: &str,
    depth: u8,
    args: &ConsumedArgs,
    server: &Server,
) -> Result<(), CommandError> {
    if depth >= 1 {
        let world = text_arg(args, "world")?;
        require_world(server, &world)?;
        task::edit_selection(key, |s| s.world = Some(world));
    }
    if depth >= 2 {
        let shape: Shape = parse(&text_arg(args, "shape")?)?;
        task::edit_selection(key, |s| s.shape = shape);
    }
    if depth >= 4 {
        let (x, z) = (int_arg(args, "centerX")?, int_arg(args, "centerZ")?);
        task::edit_selection(key, |s| {
            s.center_x = x;
            s.center_z = z;
        });
    }
    if depth >= 5 {
        let rx = int_arg(args, "radius")?;
        let rz = if depth >= 6 {
            int_arg(args, "radiusZ")?
        } else {
            rx
        };
        check_radius(rx).map_err(fail)?;
        check_radius(rz).map_err(fail)?;
        task::edit_selection(key, |s| s.set_radius(rx, rz));
    }
    Ok(())
}

/// The world of a `pause|continue|cancel` command, when given.
fn optional_world(
    server: &Server,
    args: &ConsumedArgs,
    given: bool,
) -> Result<Option<String>, CommandError> {
    if !given {
        return Ok(None);
    }
    let world = text_arg(args, "world")?;
    require_world(server, &world)?;
    Ok(Some(world))
}

impl CommandHandler for Handler {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let (key, starter) = who(&sender);
        match self.0 {
            Kind::Start(depth) => {
                apply_selection_args(&key, depth, &args, &server)?;
                let world = resolve_world(&server, &sender, &key)?;
                require_world(&server, &world)?;
                let sel = task::selection(&key);
                let mut spec = sel.to_spec(world.clone());
                let mut csv = None;
                match sel.pattern {
                    Pattern::Csv => {
                        let name = sel
                            .csv
                            .as_deref()
                            .ok_or_else(|| fail("Pattern csv needs a file name."))?;
                        csv = Some(task::read_csv(name).map_err(fail)?);
                    }
                    Pattern::World => {
                        let w = server
                            .get_world_by_name(&world)
                            .ok_or_else(|| fail(format!("World '{world}' not found.")))?;
                        let border = w.get_world_border();
                        check_border(border.get_diameter()).map_err(fail)?;
                        spec.apply_world_border(
                            border.get_center_x(),
                            border.get_center_z(),
                            border.get_diameter(),
                        );
                    }
                    _ => {}
                }
                let total = task::start(spec, csv, starter).map_err(fail)?;
                say(
                    &sender,
                    format!(
                        "[ChunkLoader] Task started for {world} at {}, {} with a radius of {} ({total} chunks, {} {}).",
                        sel.center_x,
                        sel.center_z,
                        sel.radius_text(),
                        sel.shape.name(),
                        sel.pattern.name()
                    ),
                );
            }
            Kind::Trim(t) => {
                apply_selection_args(&key, t.depth, &args, &server)?;
                let world = resolve_world(&server, &sender, &key)?;
                require_world(&server, &world)?;
                if task::has_task(&world) {
                    return Err(fail(format!(
                        "A task is already present for {world}. Cancel it first."
                    )));
                }
                let sel = task::selection(&key);
                let mut spec = sel.to_spec(world.clone());
                let outside = t.mode != Mode::Inside;
                let inhabited_max = if t.inhabited {
                    Some(i64::from(int_arg(&args, "ticks")?))
                } else {
                    None
                };
                // Outside mode keeps a margin around non-rectangular shapes, see `keep_margin`.
                let margin = TrimSpec::keep_margin(spec.shape);
                let trim = TrimSpec {
                    outside,
                    inhabited_max,
                    keep_shape: spec.shape,
                    keep_center_x: spec.center_x,
                    keep_center_z: spec.center_z,
                    keep_radius_x: spec.radius_x.saturating_add(margin),
                    keep_radius_z: spec.radius_z.saturating_add(margin),
                };
                let scope = if outside {
                    // Region files cannot be listed, so the scan covers the world border square.
                    let w = server
                        .get_world_by_name(&world)
                        .ok_or_else(|| fail(format!("World '{world}' not found.")))?;
                    let border = w.get_world_border();
                    check_border(border.get_diameter()).map_err(fail)?;
                    spec.apply_world_border(
                        border.get_center_x(),
                        border.get_center_z(),
                        border.get_diameter(),
                    );
                    format!(
                        "every generated chunk outside the {} of radius {} at {}, {} (scanning {} chunks of world border area)",
                        sel.shape.name(),
                        sel.radius_text(),
                        sel.center_x,
                        sel.center_z,
                        spec.total()
                    )
                } else {
                    format!(
                        "every generated chunk inside the {} of radius {} at {}, {}",
                        sel.shape.name(),
                        sel.radius_text(),
                        sel.center_x,
                        sel.center_z
                    )
                };
                spec.pattern = Pattern::Region;
                spec.csv = None;
                spec.only_existing = false;
                spec.kind = TaskKind::Trim;
                spec.trim = Some(trim);
                let limit = inhabited_max
                    .map(|n| format!(" with an inhabited time of at most {n} ticks"))
                    .unwrap_or_default();
                task::set_pending(&key, Action::Trim(Box::new(spec), starter));
                say(
                    &sender,
                    format!(
                        "[ChunkLoader] This will permanently delete {scope} in {world}{limit}. Loaded chunks are retried for a few minutes, then skipped. Run /chunkloader confirm within 30 seconds."
                    ),
                );
            }
            Kind::Pause(given) => {
                let world = optional_world(&server, &args, given)?;
                match task::pause(world.as_deref()) {
                    0 => return Err(fail("No running tasks to pause.")),
                    n => say(&sender, format!("[ChunkLoader] Paused {n} task(s).")),
                }
            }
            Kind::Continue(given) => {
                let world = optional_world(&server, &args, given)?;
                let (n, refused) = task::resume(world.as_deref(), starter);
                for line in &refused {
                    say(&sender, line);
                }
                match n {
                    0 if refused.is_empty() => return Err(fail("No paused tasks to continue.")),
                    0 => {}
                    n => say(&sender, format!("[ChunkLoader] Continuing {n} task(s).")),
                }
            }
            Kind::Cancel(given) => {
                let world = optional_world(&server, &args, given)?;
                let n = task::count(world.as_deref());
                if n == 0 {
                    return Err(fail("No tasks to cancel."));
                }
                task::set_pending(&key, Action::Cancel(world));
                say(
                    &sender,
                    format!(
                        "[ChunkLoader] This will cancel {n} task(s). Run /chunkloader confirm within 30 seconds."
                    ),
                );
            }
            Kind::Confirm => match task::confirm(&key) {
                Ok(msg) => say(&sender, msg),
                Err(e) => return Err(fail(e)),
            },
            Kind::Reload => match task::reload_config() {
                Some(w) => say(
                    &sender,
                    format!("[ChunkLoader] Config reloaded with defaults: {w}."),
                ),
                None => say(&sender, "[ChunkLoader] Config reloaded."),
            },
            Kind::Quiet => {
                let secs = int_arg(&args, "seconds")?.max(1);
                let secs = task::set_update_interval(u64::from(secs.unsigned_abs()));
                say(
                    &sender,
                    format!("[ChunkLoader] Progress messages every {secs} second(s)."),
                );
            }
            Kind::Silent => {
                let on = task::toggle_silent();
                say(
                    &sender,
                    format!(
                        "[ChunkLoader] Progress messages are now {}.",
                        if on { "off (silent)" } else { "on" }
                    ),
                );
            }
            Kind::Limit => {
                let cps = int_arg(&args, "cps")?.max(0);
                task::set_rate_limit(cps.unsigned_abs());
                if cps == 0 {
                    say(&sender, "[ChunkLoader] Rate limit removed.");
                } else {
                    say(
                        &sender,
                        format!("[ChunkLoader] Limited to {cps} chunks per second per task."),
                    );
                }
            }
            Kind::Help(given) => {
                let page = if given { int_arg(&args, "page")? } else { 1 };
                let (lines, page, pages) = help::page(
                    help::ENTRIES,
                    page.max(1).unsigned_abs() as usize,
                    help::PER_PAGE,
                );
                say(&sender, format!("[ChunkLoader] Commands, page {page}/{pages}:"));
                for line in lines {
                    say(&sender, line);
                }
            }
            Kind::Progress => {
                let lines = task::status_lines();
                if lines.is_empty() {
                    say(&sender, "[ChunkLoader] No tasks are running.");
                }
                for line in lines {
                    say(&sender, line);
                }
            }
            Kind::World => {
                let world = text_arg(&args, "world")?;
                require_world(&server, &world)?;
                task::edit_selection(&key, |s| s.world = Some(world.clone()));
                say(&sender, format!("[ChunkLoader] World changed to {world}."));
            }
            Kind::Center(explicit) => {
                let (x, z) = if explicit {
                    (int_arg(&args, "x")?, int_arg(&args, "z")?)
                } else {
                    let pos = sender
                        .position()
                        .ok_or_else(|| fail("Only players can omit the coordinates."))?;
                    (pos.0.floor() as i32, pos.2.floor() as i32)
                };
                task::edit_selection(&key, |s| {
                    s.center_x = x;
                    s.center_z = z;
                });
                say(&sender, format!("[ChunkLoader] Center changed to {x}, {z}."));
            }
            Kind::Radius(two) => {
                let rx = int_arg(&args, "radius")?;
                let rz = if two { int_arg(&args, "radiusZ")? } else { rx };
                check_radius(rx).map_err(fail)?;
                check_radius(rz).map_err(fail)?;
                task::edit_selection(&key, |s| s.set_radius(rx, rz));
                say(
                    &sender,
                    format!(
                        "[ChunkLoader] Radius changed to {}.",
                        task::selection(&key).radius_text()
                    ),
                );
            }
            Kind::Corners => {
                let (x1, z1) = (int_arg(&args, "x1")?, int_arg(&args, "z1")?);
                let (x2, z2) = (int_arg(&args, "x2")?, int_arg(&args, "z2")?);
                let mut probe = Selection::default();
                probe.set_corners(x1, z1, x2, z2);
                check_radius(probe.radius_x).map_err(fail)?;
                check_radius(probe.radius_z).map_err(fail)?;
                task::edit_selection(&key, |s| s.set_corners(x1, z1, x2, z2));
                let sel = task::selection(&key);
                say(
                    &sender,
                    format!(
                        "[ChunkLoader] Selection set to a rectangle centered at {}, {} with a radius of {}.",
                        sel.center_x,
                        sel.center_z,
                        sel.radius_text()
                    ),
                );
            }
            Kind::Shape => {
                let shape: Shape = parse(&text_arg(&args, "shape")?)?;
                task::edit_selection(&key, |s| s.shape = shape);
                say(
                    &sender,
                    format!("[ChunkLoader] Shape changed to {}.", shape.name()),
                );
            }
            Kind::Pattern(with_value) => {
                let name = text_arg(&args, "pattern")?;
                let value = if with_value {
                    Some(text_arg(&args, "value")?)
                } else {
                    None
                };
                let (pattern, csv) = parse_pattern_args(&name, value.as_deref()).map_err(fail)?;
                task::edit_selection(&key, |s| {
                    s.pattern = pattern;
                    s.csv.clone_from(&csv);
                });
                let suffix = csv.map(|c| format!(" ({c}.csv)")).unwrap_or_default();
                say(
                    &sender,
                    format!("[ChunkLoader] Pattern changed to {}{suffix}.", pattern.name()),
                );
            }
            Kind::Spawn => {
                let world = resolve_world(&server, &sender, &key)?;
                let w = server
                    .get_world_by_name(&world)
                    .ok_or_else(|| fail(format!("World '{world}' not found.")))?;
                let pos = w.get_spawn_location().pos;
                task::edit_selection(&key, |s| {
                    s.world = Some(world);
                    s.center_x = pos.x;
                    s.center_z = pos.z;
                });
                say(
                    &sender,
                    format!(
                        "[ChunkLoader] Center changed to world spawn {}, {}.",
                        pos.x, pos.z
                    ),
                );
            }
            Kind::WorldBorder => {
                let world = resolve_world(&server, &sender, &key)?;
                let w = server
                    .get_world_by_name(&world)
                    .ok_or_else(|| fail(format!("World '{world}' not found.")))?;
                let border = w.get_world_border();
                let (cx, cz) = (
                    border.get_center_x().floor() as i32,
                    border.get_center_z().floor() as i32,
                );
                let radius = (border.get_diameter() / 2.0)
                    .ceil()
                    .clamp(1.0, f64::from(MAX_RADIUS_BLOCKS)) as i32;
                task::edit_selection(&key, |s| {
                    s.world = Some(world);
                    s.center_x = cx;
                    s.center_z = cz;
                    s.set_radius(radius, radius);
                });
                say(
                    &sender,
                    format!(
                        "[ChunkLoader] Selection set from world border: center {cx}, {cz}, radius {radius} blocks."
                    ),
                );
            }
        }
        Ok(1)
    }
}

fn lit(name: &str) -> CommandNode {
    CommandNode::literal(name)
}

fn int_node(name: &str, min: Option<i32>) -> CommandNode {
    CommandNode::argument(name, &ArgumentType::Integer((min, None)))
}

fn word_node(name: &str) -> CommandNode {
    CommandNode::argument(name, &ArgumentType::String(StringType::SingleWord))
}

fn leaf(name: &str, kind: Kind) -> CommandNode {
    lit(name).execute(Handler(kind))
}

/// `pause|continue|cancel [world]`.
fn optional_world_command(name: &str, make: fn(bool) -> Kind) -> CommandNode {
    lit(name)
        .execute(Handler(make(false)))
        .then(word_node("world").execute(Handler(make(true))))
}

/// Adds `inside|outside` and `inhabited <ticks>` as optional endings after a trim argument.
fn with_trim_tails(node: CommandNode, depth: u8) -> CommandNode {
    let handler = |mode, inhabited| {
        Handler(Kind::Trim(TrimArgs {
            depth,
            mode,
            inhabited,
        }))
    };
    let inhabited =
        |mode| lit("inhabited").then(int_node("ticks", Some(0)).execute(handler(mode, true)));
    node.then(
        lit("inside")
            .execute(handler(Mode::Inside, false))
            .then(inhabited(Mode::Inside)),
    )
    .then(
        lit("outside")
            .execute(handler(Mode::Outside, false))
            .then(inhabited(Mode::Outside)),
    )
    .then(inhabited(Mode::Default))
}

fn trim_command() -> CommandNode {
    let at = |depth| {
        Handler(Kind::Trim(TrimArgs {
            depth,
            mode: Mode::Default,
            inhabited: false,
        }))
    };
    let radius_z = with_trim_tails(int_node("radiusZ", Some(1)).execute(at(6)), 6);
    let radius = with_trim_tails(int_node("radius", Some(1)).execute(at(5)), 5).then(radius_z);
    let center_z = with_trim_tails(int_node("centerZ", None).execute(at(4)), 4).then(radius);
    let center_x = int_node("centerX", None).then(center_z);
    let shape = with_trim_tails(word_node("shape").execute(at(2)), 2).then(center_x);
    let world = with_trim_tails(word_node("world").execute(at(1)), 1).then(shape);
    with_trim_tails(lit("trim").execute(at(0)), 0).then(world)
}

pub fn build() -> Command {
    let start_radius_z = int_node("radiusZ", Some(1)).execute(Handler(Kind::Start(6)));
    let start_radius = int_node("radius", Some(1))
        .execute(Handler(Kind::Start(5)))
        .then(start_radius_z);
    let start_cz = int_node("centerZ", None)
        .execute(Handler(Kind::Start(4)))
        .then(start_radius);
    let start_cx = int_node("centerX", None).then(start_cz);
    let start_shape = word_node("shape")
        .execute(Handler(Kind::Start(2)))
        .then(start_cx);
    let start_world = word_node("world")
        .execute(Handler(Kind::Start(1)))
        .then(start_shape);
    let start = lit("start")
        .execute(Handler(Kind::Start(0)))
        .then(start_world);

    let center = lit("center")
        .execute(Handler(Kind::Center(false)))
        .then(int_node("x", None).then(int_node("z", None).execute(Handler(Kind::Center(true)))));

    let shape = lit("shape").then(word_node("shape").execute(Handler(Kind::Shape)));
    let pattern = lit("pattern").then(
        word_node("pattern")
            .execute(Handler(Kind::Pattern(false)))
            .then(word_node("value").execute(Handler(Kind::Pattern(true)))),
    );
    let world = lit("world").then(word_node("world").execute(Handler(Kind::World)));
    let radius = lit("radius").then(
        int_node("radius", Some(1))
            .execute(Handler(Kind::Radius(false)))
            .then(int_node("radiusZ", Some(1)).execute(Handler(Kind::Radius(true)))),
    );
    let corners =
        lit("corners").then(int_node("x1", None).then(int_node("z1", None).then(
            int_node("x2", None).then(int_node("z2", None).execute(Handler(Kind::Corners))),
        )));
    let quiet = lit("quiet").then(int_node("seconds", Some(1)).execute(Handler(Kind::Quiet)));
    let limit = lit("limit").then(int_node("cps", Some(0)).execute(Handler(Kind::Limit)));
    let help = lit("help")
        .execute(Handler(Kind::Help(false)))
        .then(int_node("page", Some(1)).execute(Handler(Kind::Help(true))));

    Command::new(
        &["chunkloader".to_string()],
        "Pre-generate chunks around a center point",
    )
    .then(start)
    .then(optional_world_command("pause", Kind::Pause))
    .then(optional_world_command("continue", Kind::Continue))
    .then(optional_world_command("cancel", Kind::Cancel))
    .then(leaf("confirm", Kind::Confirm))
    .then(leaf("progress", Kind::Progress))
    .then(trim_command())
    .then(world)
    .then(center)
    .then(radius)
    .then(corners)
    .then(shape)
    .then(pattern)
    .then(leaf("spawn", Kind::Spawn))
    .then(leaf("worldborder", Kind::WorldBorder))
    .then(leaf("reload", Kind::Reload))
    .then(quiet)
    .then(leaf("silent", Kind::Silent))
    .then(limit)
    .then(help)
}

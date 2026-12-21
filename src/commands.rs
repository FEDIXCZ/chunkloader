//! The `/chunkloader` command tree.

use pumpkin_plugin_api::{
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
    lang::{Lang, Msg},
    model::{
        MAX_INHABITED_MINUTES, MAX_RADIUS_BLOCKS, Selection, TICKS_PER_MINUTE, TaskKind, TrimSpec,
        check_border, check_radius,
    },
    msg,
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
    /// `inhabited <minutes>` follows.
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
    Update,
    Quiet,
    Silent,
    Chat,
    Limit,
    /// `help`; `true` when a page argument is present.
    Help(bool),
}

struct Handler(Kind);

/// Error replies are messages until the handler renders them for the sender.
fn fail(m: Msg) -> Msg {
    m
}

fn say(sender: &CommandSender, lang: Lang, m: impl Into<Msg>) {
    sender.send_message(TextComponent::text(&m.into().render(lang)));
}

/// Players get their client language, the console the configured one.
fn sender_lang(sender: &CommandSender) -> Lang {
    sender
        .as_player()
        .map_or_else(task::log_lang, |p| Lang::from_locale(&p.get_locale()))
}

fn text_arg(args: &ConsumedArgs, key: &str) -> Result<String, Msg> {
    match args.get_value(key) {
        Arg::Simple(s) | Arg::Msg(s) => Ok(s),
        _ => Err(msg!("Missing argument '{0}'.", key)),
    }
}

fn int_arg(args: &ConsumedArgs, key: &str) -> Result<i32, Msg> {
    match args.get_value(key) {
        Arg::Num(Ok(Number::Int32(v))) => Ok(v),
        Arg::Num(Ok(Number::Int64(v))) => i32::try_from(v).map_err(|_| msg!("Number too large.")),
        _ => Err(msg!("Missing or invalid number '{0}'.", key)),
    }
}

fn parse<T: std::str::FromStr<Err = Msg>>(s: &str) -> Result<T, Msg> {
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
fn resolve_world(server: &Server, sender: &CommandSender, key: &str) -> Result<String, Msg> {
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
        .ok_or_else(|| msg!("No worlds are loaded."))
}

fn not_found(world: &str) -> Msg {
    msg!("World '{0}' not found.", world)
}

fn require_world(server: &Server, name: &str) -> Result<(), Msg> {
    server
        .get_world_by_name(name)
        .map(|_| ())
        .ok_or_else(|| not_found(name))
}

/// Applies the leading `start`/`trim` arguments to the sender's selection.
fn apply_selection_args(
    key: &str,
    depth: u8,
    args: &ConsumedArgs,
    server: &Server,
) -> Result<(), Msg> {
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
) -> Result<Option<String>, Msg> {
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
        let lang = sender_lang(&sender);
        self.run(&sender, &server, &args, lang)
            .await
            .map_err(|m| CommandError::CommandFailed(TextComponent::text(&m.render(lang))))
    }
}

impl Handler {
    async fn run(
        &self,
        sender: &CommandSender,
        server: &Server,
        args: &ConsumedArgs,
        lang: Lang,
    ) -> Result<i32, Msg> {
        let (key, starter) = who(sender);
        match self.0 {
            Kind::Start(depth) => {
                apply_selection_args(&key, depth, args, server)?;
                let world = resolve_world(server, sender, &key)?;
                require_world(server, &world)?;
                let sel = task::selection(&key);
                let mut spec = sel.to_spec(world.clone());
                let mut csv = None;
                match sel.pattern {
                    Pattern::Csv => {
                        let name = sel
                            .csv
                            .as_deref()
                            .ok_or_else(|| msg!("Pattern csv needs a file name."))?;
                        csv = Some(task::read_csv(name).map_err(fail)?);
                    }
                    Pattern::World => {
                        let w = server
                            .get_world_by_name(&world)
                            .ok_or_else(|| not_found(&world))?;
                        let border = w.get_world_border();
                        check_border(border.get_diameter(), task::config().max_border_diameter)
                            .map_err(fail)?;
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
                    sender,
                    lang,
                    msg!(
                        "[ChunkLoader] Task started for {0} at {1}, {2} with a radius of {3} ({4} chunks, {5} {6}).",
                        &world,
                        sel.center_x,
                        sel.center_z,
                        sel.radius_text(),
                        total,
                        sel.shape.name(),
                        sel.pattern.name()
                    ),
                );
            }
            Kind::Trim(t) => {
                apply_selection_args(&key, t.depth, args, server)?;
                let world = resolve_world(server, sender, &key)?;
                require_world(server, &world)?;
                if task::has_task(&world) {
                    return Err(task::already_present(&world));
                }
                let sel = task::selection(&key);
                let mut spec = sel.to_spec(world.clone());
                let outside = t.mode != Mode::Inside;
                let minutes = if t.inhabited {
                    Some(int_arg(args, "minutes")?.clamp(0, MAX_INHABITED_MINUTES))
                } else {
                    None
                };
                // Outside mode keeps a margin around non-rectangular shapes, see `keep_margin`.
                let margin = TrimSpec::keep_margin(spec.shape);
                let trim = TrimSpec {
                    outside,
                    inhabited_max: minutes.map(|m| i64::from(m) * TICKS_PER_MINUTE),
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
                        .ok_or_else(|| not_found(&world))?;
                    let border = w.get_world_border();
                    check_border(border.get_diameter(), task::config().max_border_diameter)
                        .map_err(fail)?;
                    spec.apply_world_border(
                        border.get_center_x(),
                        border.get_center_z(),
                        border.get_diameter(),
                    );
                    msg!(
                        "every generated chunk outside the {0} of radius {1} at {2}, {3} (scanning {4} chunks of world border area)",
                        sel.shape.name(),
                        sel.radius_text(),
                        sel.center_x,
                        sel.center_z,
                        spec.total()
                    )
                } else {
                    msg!(
                        "every generated chunk inside the {0} of radius {1} at {2}, {3}",
                        sel.shape.name(),
                        sel.radius_text(),
                        sel.center_x,
                        sel.center_z
                    )
                };
                let scope = match minutes {
                    Some(m) => msg!(
                        "{0}, only where players spent at most {1} minute(s) (accurate to about a minute; such chunks are loaded once to read the time, so this trim is slower)",
                        scope,
                        m
                    ),
                    None => scope,
                };
                spec.pattern = Pattern::Region;
                spec.csv = None;
                spec.only_existing = false;
                spec.kind = TaskKind::Trim;
                spec.trim = Some(trim);
                task::set_pending(&key, Action::Trim(Box::new(spec), starter));
                say(
                    sender,
                    lang,
                    msg!(
                        "[ChunkLoader] This will permanently delete {0} in {1}. Loaded chunks are retried for a few minutes, then skipped. Run /chunkloader confirm within 30 seconds.",
                        scope,
                        &world
                    ),
                );
            }
            Kind::Pause(given) => {
                let world = optional_world(server, args, given)?;
                match task::pause(world.as_deref()) {
                    0 => return Err(msg!("No running tasks to pause.")),
                    n => say(sender, lang, msg!("[ChunkLoader] Paused {0} task(s).", n)),
                }
            }
            Kind::Continue(given) => {
                let world = optional_world(server, args, given)?;
                let (n, refused) = task::resume(world.as_deref(), starter);
                for line in &refused {
                    say(sender, lang, line);
                }
                match n {
                    0 if refused.is_empty() => return Err(msg!("No paused tasks to continue.")),
                    0 => {}
                    n => say(
                        sender,
                        lang,
                        msg!("[ChunkLoader] Continuing {0} task(s).", n),
                    ),
                }
            }
            Kind::Cancel(given) => {
                let world = optional_world(server, args, given)?;
                let n = task::count(world.as_deref());
                if n == 0 {
                    return Err(msg!("No tasks to cancel."));
                }
                task::set_pending(&key, Action::Cancel(world));
                say(
                    sender,
                    lang,
                    msg!(
                        "[ChunkLoader] This will cancel {0} task(s). Run /chunkloader confirm within 30 seconds.",
                        n
                    ),
                );
            }
            Kind::Confirm => match task::confirm(&key) {
                Ok(msg) => say(sender, lang, msg),
                Err(e) => return Err(e),
            },
            Kind::Update => match crate::updater::fetch().await {
                Ok(Some(release)) => {
                    say(sender, lang, crate::update::notice(&release));
                    if crate::update::record(Some(release)) {
                        crate::updater::announce(server).await;
                    }
                }
                Ok(None) => say(
                    sender,
                    lang,
                    msg!(
                        "[ChunkLoader] You are running the latest version ({0}).",
                        env!("CARGO_PKG_VERSION")
                    ),
                ),
                Err(e) => return Err(msg!("Update check failed: {0}", e)),
            },
            Kind::Reload => match task::reload_config() {
                Some(w) => say(
                    sender,
                    lang,
                    msg!("[ChunkLoader] Config reloaded with defaults: {0}.", w),
                ),
                None => say(sender, lang, msg!("[ChunkLoader] Config reloaded.")),
            },
            Kind::Quiet => {
                let secs = int_arg(args, "seconds")?.max(1);
                let secs = task::set_update_interval(u64::from(secs.unsigned_abs()));
                say(
                    sender,
                    lang,
                    msg!("[ChunkLoader] Progress messages every {0} second(s).", secs),
                );
            }
            Kind::Chat => {
                let on = task::toggle_chat_progress();
                say(
                    sender,
                    lang,
                    if on {
                        msg!("[ChunkLoader] Progress in chat is now on.")
                    } else {
                        msg!("[ChunkLoader] Progress in chat is now off.")
                    },
                );
            }
            Kind::Silent => {
                let on = task::toggle_silent();
                say(
                    sender,
                    lang,
                    if on {
                        msg!("[ChunkLoader] Progress messages are now off (silent).")
                    } else {
                        msg!("[ChunkLoader] Progress messages are now on.")
                    },
                );
            }
            Kind::Limit => {
                let cps = int_arg(args, "cps")?.max(0);
                task::set_rate_limit(cps.unsigned_abs());
                if cps == 0 {
                    say(sender, lang, msg!("[ChunkLoader] Rate limit removed."));
                } else {
                    say(
                        sender,
                        lang,
                        msg!(
                            "[ChunkLoader] Limited to {0} chunks per second per task.",
                            cps
                        ),
                    );
                }
            }
            Kind::Help(given) => {
                let page = if given { int_arg(args, "page")? } else { 1 };
                let (lines, page, pages) = help::page(
                    help::ENTRIES,
                    page.max(1).unsigned_abs() as usize,
                    help::PER_PAGE,
                    lang,
                );
                say(
                    sender,
                    lang,
                    msg!("[ChunkLoader] Commands, page {0}/{1}:", page, pages),
                );
                for line in lines {
                    say(sender, lang, line);
                }
            }
            Kind::Progress => {
                let lines = task::status_lines();
                if lines.is_empty() {
                    say(sender, lang, msg!("[ChunkLoader] No tasks are running."));
                }
                for line in lines {
                    say(sender, lang, line);
                }
            }
            Kind::World => {
                let world = text_arg(args, "world")?;
                require_world(server, &world)?;
                task::edit_selection(&key, |s| s.world = Some(world.clone()));
                say(
                    sender,
                    lang,
                    msg!("[ChunkLoader] World changed to {0}.", &world),
                );
            }
            Kind::Center(explicit) => {
                let (x, z) = if explicit {
                    (int_arg(args, "x")?, int_arg(args, "z")?)
                } else {
                    let pos = sender
                        .position()
                        .ok_or_else(|| msg!("Only players can omit the coordinates."))?;
                    (pos.0.floor() as i32, pos.2.floor() as i32)
                };
                task::edit_selection(&key, |s| {
                    s.center_x = x;
                    s.center_z = z;
                });
                say(
                    sender,
                    lang,
                    msg!("[ChunkLoader] Center changed to {0}, {1}.", x, z),
                );
            }
            Kind::Radius(two) => {
                let rx = int_arg(args, "radius")?;
                let rz = if two { int_arg(args, "radiusZ")? } else { rx };
                check_radius(rx).map_err(fail)?;
                check_radius(rz).map_err(fail)?;
                task::edit_selection(&key, |s| s.set_radius(rx, rz));
                say(
                    sender,
                    lang,
                    msg!(
                        "[ChunkLoader] Radius changed to {0}.",
                        task::selection(&key).radius_text()
                    ),
                );
            }
            Kind::Corners => {
                let (x1, z1) = (int_arg(args, "x1")?, int_arg(args, "z1")?);
                let (x2, z2) = (int_arg(args, "x2")?, int_arg(args, "z2")?);
                let mut probe = Selection::default();
                probe.set_corners(x1, z1, x2, z2);
                check_radius(probe.radius_x).map_err(fail)?;
                check_radius(probe.radius_z).map_err(fail)?;
                task::edit_selection(&key, |s| s.set_corners(x1, z1, x2, z2));
                let sel = task::selection(&key);
                say(
                    sender,
                    lang,
                    msg!(
                        "[ChunkLoader] Selection set to a rectangle centered at {0}, {1} with a radius of {2}.",
                        sel.center_x,
                        sel.center_z,
                        sel.radius_text()
                    ),
                );
            }
            Kind::Shape => {
                let shape: Shape = parse(&text_arg(args, "shape")?)?;
                task::edit_selection(&key, |s| s.shape = shape);
                say(
                    sender,
                    lang,
                    msg!("[ChunkLoader] Shape changed to {0}.", shape.name()),
                );
            }
            Kind::Pattern(with_value) => {
                let name = text_arg(args, "pattern")?;
                let value = if with_value {
                    Some(text_arg(args, "value")?)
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
                    sender,
                    lang,
                    msg!(
                        "[ChunkLoader] Pattern changed to {0}{1}.",
                        pattern.name(),
                        suffix
                    ),
                );
            }
            Kind::Spawn => {
                let world = resolve_world(server, sender, &key)?;
                let w = server
                    .get_world_by_name(&world)
                    .ok_or_else(|| not_found(&world))?;
                let pos = w.get_spawn_location().pos;
                task::edit_selection(&key, |s| {
                    s.world = Some(world);
                    s.center_x = pos.x;
                    s.center_z = pos.z;
                });
                say(
                    sender,
                    lang,
                    msg!(
                        "[ChunkLoader] Center changed to world spawn {0}, {1}.",
                        pos.x,
                        pos.z
                    ),
                );
            }
            Kind::WorldBorder => {
                let world = resolve_world(server, sender, &key)?;
                let w = server
                    .get_world_by_name(&world)
                    .ok_or_else(|| not_found(&world))?;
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
                    sender,
                    lang,
                    msg!(
                        "[ChunkLoader] Selection set from world border: center {0}, {1}, radius {2} blocks.",
                        cx,
                        cz,
                        radius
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

/// `inhabited <minutes>` ending a trim command.
fn inhabited_tail(depth: u8, mode: Mode) -> CommandNode {
    lit("inhabited").then(
        int_node("minutes", Some(0)).execute(Handler(Kind::Trim(TrimArgs {
            depth,
            mode,
            inhabited: true,
        }))),
    )
}

/// Adds `[inside|outside] [inhabited <minutes>]` as optional endings after a trim argument.
fn with_trim_tails(node: CommandNode, depth: u8) -> CommandNode {
    let handler = |mode| {
        Handler(Kind::Trim(TrimArgs {
            depth,
            mode,
            inhabited: false,
        }))
    };
    node.then(
        lit("inside")
            .execute(handler(Mode::Inside))
            .then(inhabited_tail(depth, Mode::Inside)),
    )
    .then(
        lit("outside")
            .execute(handler(Mode::Outside))
            .then(inhabited_tail(depth, Mode::Outside)),
    )
    .then(inhabited_tail(depth, Mode::Default))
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
    .then(leaf("update", Kind::Update))
    .then(quiet)
    .then(leaf("silent", Kind::Silent))
    .then(leaf("chat", Kind::Chat))
    .then(limit)
    .then(help)
}

//! MCP server giving Claude sessions the board and the room. One per session, over stdio.

use base64::Engine;
use nuke_desktop::board::{self, BoardItem};
use nuke_desktop::cards::{self, Body, Card, ChartStyle, Level, Series, Stat, Step, StepState};
use nuke_desktop::{inbox, room};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, CustomNotification, ProtocolVersion, ServerCapabilities, ServerConfig,
    ServerNotification,
};
use rmcp::{schemars, tool, tool_handler, tool_router, Peer, RoleServer, ServerHandler, ServiceExt};
use serde::Deserialize;
use std::borrow::Cow;
use std::io::Cursor;
use std::path::Path;
use std::time::Duration;

const NOTE_W: f32 = 220.0;
/// Larger images are scaled down before being sent to the model.
const MAX_SIDE: u32 = 1568;

/// The calling session's name, from the record Claude Code keeps for our parent process.
fn caller() -> String {
    let ppid = std::os::unix::process::parent_id();
    let meta = dirs::home_dir()
        .and_then(|h| std::fs::read_to_string(h.join(format!(".claude/sessions/{ppid}.json"))).ok())
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
    let field = |k: &str| {
        let v = meta.as_ref()?.get(k)?.as_str()?;
        (!v.is_empty()).then(|| v.to_string())
    };
    field("name")
        .or_else(|| field("cwd").and_then(|c| Some(Path::new(&c).file_name()?.to_string_lossy().into_owned())))
        .unwrap_or_else(|| format!("agent-{ppid}"))
}

fn text(s: impl Into<String>) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(s)])
}

fn fail(s: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(s)])
}

/// Skills live in `skills/<name>/SKILL.md` under the hub; a skill may be a link to a folder elsewhere.
fn skills_in(hub: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(hub.join("skills"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("SKILL.md").is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn skill_in(hub: &Path, name: Option<&str>, file: Option<&str>) -> Result<String, String> {
    let names = skills_in(hub);
    let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) else {
        if names.is_empty() {
            return Ok("There are no skills yet.".into());
        }
        let about = |n: &String| {
            let raw = std::fs::read_to_string(hub.join("skills").join(n).join("SKILL.md")).unwrap_or_default();
            let line = raw.lines().find_map(|l| l.strip_prefix("description:")).unwrap_or_default();
            format!("- {n}: {}", line.trim())
        };
        return Ok(names.iter().map(about).collect::<Vec<_>>().join("\n"));
    };
    // Only a listed name is joined to the path, and the file must stay inside that skill.
    if !names.iter().any(|n| n == name) {
        return Err(format!("There is no skill called {name}. Skills: {}", names.join(", ")));
    }
    let folder = hub.join("skills").join(name).canonicalize().map_err(|e| e.to_string())?;
    let file = file.unwrap_or("SKILL.md");
    let path = folder.join(file).canonicalize().map_err(|_| format!("{name} has no file {file}."))?;
    if !path.starts_with(&folder) {
        return Err(format!("{file} is outside the skill."));
    }
    let body = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    Ok(format!("Folder: {}\n\n{body}", folder.display()))
}

/// Where a new item goes when no position is given: under everything, at the left edge.
fn below(items: &[BoardItem]) -> (f32, f32) {
    let corners: Vec<(f32, f32)> = items
        .iter()
        .filter_map(|it| match it {
            BoardItem::Rect { x1, y2, .. } => Some((*x1, *y2)),
            BoardItem::Arrow { x1, y1, x2, y2, .. } => Some((x1.min(*x2), y1.max(*y2))),
            BoardItem::Pen { pts, .. } => pts.iter().map(|p| (p[0], p[1])).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))),
            BoardItem::Text { x, y, .. } => Some((*x, y + 24.0)),
            BoardItem::Note { x, y, .. } => Some((*x, y + 120.0)),
            BoardItem::Image { x, y, h, .. } => Some((*x, y + h)),
        })
        .collect();
    let left = corners.iter().map(|c| c.0).reduce(f32::min);
    let bottom = corners.iter().map(|c| c.1).reduce(f32::max);
    match (left, bottom) {
        (Some(x), Some(y)) => (x, y + 40.0),
        _ => (80.0, 80.0),
    }
}

fn label_of(item: &BoardItem) -> String {
    match item {
        BoardItem::Rect { label, .. } => label.clone(),
        BoardItem::Text { text, .. } | BoardItem::Note { text, .. } => text.clone(),
        BoardItem::Image { filename, .. } => filename.clone(),
        _ => String::new(),
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
struct BoardArg {
    /// Board name. Defaults to Main.
    board: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct IdArg {
    /// Item id from board_list.
    id: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct NoteArg {
    text: String,
    /// Session the note hands work to.
    to: Option<String>,
    x: Option<f32>,
    y: Option<f32>,
    /// Board name. Defaults to Main.
    board: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ImageArg {
    /// Absolute path of an image file.
    path: String,
    caption: Option<String>,
    /// Board name. Defaults to Main.
    board: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct SinceArg {
    /// Return only messages after this message id.
    since: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct PostArg {
    text: String,
    /// Session the message is meant for. Everyone can still read it.
    to: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct StatArg {
    label: String,
    value: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct StepArg {
    text: String,
    /// pending (default), running, done or failed
    state: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct SeriesArg {
    name: Option<String>,
    /// One number per label.
    values: Vec<f64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ShowArg {
    /// Your name for this card. Showing the same key again updates it.
    key: String,
    title: String,
    /// progress, stats, checklist, table, message, choice, chart or compare
    kind: String,
    /// progress: how much is finished
    done: Option<f64>,
    /// progress: how much there is
    total: Option<f64>,
    /// progress: seconds left from now; NUKE counts it down
    eta_seconds: Option<u64>,
    /// progress: one line of detail
    note: Option<String>,
    /// progress: an absolute file path or http://localhost:PORT/ that NUKE re-reads every 2s.
    /// JSON {done,total,eta_seconds,note}, or text like "51/240 frames, 26 min left"
    source: Option<String>,
    /// stats: label and value pairs
    items: Option<Vec<StatArg>>,
    /// checklist
    steps: Option<Vec<StepArg>>,
    /// table: header cells
    columns: Option<Vec<String>>,
    /// table: rows of cells
    rows: Option<Vec<Vec<String>>>,
    /// message: the text. choice: the question
    text: Option<String>,
    /// choice: 2 to 4 short button labels
    options: Option<Vec<String>>,
    /// chart: bar (default) or line
    style: Option<String>,
    /// chart: the x axis, at most 20
    labels: Option<Vec<String>>,
    /// chart: at most 3
    series: Option<Vec<SeriesArg>>,
    /// compare: absolute path of the left image
    before: Option<String>,
    /// compare: absolute path of the right image
    after: Option<String>,
    /// compare: captions for the two images
    captions: Option<Vec<String>>,
    /// message: info (default), ok, warn or error
    level: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct KeyArg {
    key: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct SkillArg {
    /// Which skill to read. Leave out to list them.
    name: Option<String>,
    /// Another file of that skill, such as references/materials.md. Defaults to SKILL.md.
    file: Option<String>,
}

impl ShowArg {
    fn into_card(self, from: String) -> Result<Card, String> {
        let body = match self.kind.as_str() {
            "progress" => Body::Progress {
                done: self.done,
                total: self.total,
                eta_seconds: self.eta_seconds,
                note: self.note.unwrap_or_default(),
            },
            "stats" => Body::Stats {
                items: self.items.unwrap_or_default().into_iter().map(|s| Stat { label: s.label, value: s.value }).collect(),
            },
            "checklist" => {
                let mut steps = Vec::new();
                for s in self.steps.unwrap_or_default() {
                    let state = match s.state.as_deref().unwrap_or("pending") {
                        "pending" => StepState::Pending,
                        "running" => StepState::Running,
                        "done" => StepState::Done,
                        "failed" => StepState::Failed,
                        other => return Err(["Unknown step state: ", other].concat()),
                    };
                    steps.push(Step { text: s.text, state });
                }
                Body::Checklist { steps }
            }
            "table" => Body::Table { columns: self.columns.unwrap_or_default(), rows: self.rows.unwrap_or_default() },
            "message" => Body::Message {
                level: match self.level.as_deref().unwrap_or("info") {
                    "info" => Level::Info,
                    "ok" => Level::Ok,
                    "warn" => Level::Warn,
                    "error" => Level::Error,
                    other => return Err(["Unknown level: ", other].concat()),
                },
                text: self.text.unwrap_or_default(),
            },
            "choice" => Body::Choice {
                question: self.text.unwrap_or_default(),
                options: self.options.unwrap_or_default(),
                answer: None,
            },
            "chart" => Body::Chart {
                style: match self.style.as_deref().unwrap_or("bar") {
                    "bar" => ChartStyle::Bar,
                    "line" => ChartStyle::Line,
                    other => return Err(["Unknown style: ", other].concat()),
                },
                labels: self.labels.unwrap_or_default(),
                series: self
                    .series
                    .unwrap_or_default()
                    .into_iter()
                    .map(|s| Series { name: s.name.unwrap_or_default(), values: s.values })
                    .collect(),
            },
            "compare" => Body::Compare {
                before: self.before.unwrap_or_default(),
                after: self.after.unwrap_or_default(),
                captions: self.captions.unwrap_or_default(),
            },
            other => {
                return Err(["Unknown kind: ", other, ". Use progress, stats, checklist, table, message, choice, chart or compare."]
                    .concat())
            }
        };
        Ok(Card {
            from,
            pid: Some(std::os::unix::process::parent_id()),
            slot: None,
            key: self.key,
            title: self.title,
            updated: chrono::Local::now().timestamp(),
            source: self.source,
            body,
        })
    }
}

#[derive(Clone)]
struct Hub {
    who: fn() -> String,
}

#[tool_router]
impl Hub {
    #[tool(description = "List what is on a NUKE board: id, kind, label, author and, for images, the file path.")]
    fn board_list(&self, Parameters(a): Parameters<BoardArg>) -> CallToolResult {
        let name = a.board.unwrap_or_else(|| "Main".into());
        let boards = board::list_boards();
        if !boards.contains(&name) {
            return fail(format!("There is no board called {name}. Boards: {}", boards.join(", ")));
        }
        let rows: Vec<serde_json::Value> = board::load_board_named(&name)
            .iter()
            .map(|it| {
                let (author, to) = match it {
                    BoardItem::Note { author, to, .. } => (author.clone(), to.clone()),
                    BoardItem::Image { author, .. } => (author.clone(), None),
                    _ => (None, None),
                };
                serde_json::json!({
                    "id": it.id(),
                    "kind": it.kind_label(),
                    "label": label_of(it),
                    "author": author,
                    "to": to,
                    "path": it.resolved_image_path(),
                })
            })
            .collect();
        text(serde_json::json!({ "board": name, "boards": boards, "items": rows }).to_string())
    }

    #[tool(description = "Look at an image on a NUKE board. Marks you as having used it.")]
    fn board_get_image(&self, Parameters(a): Parameters<IdArg>) -> CallToolResult {
        let found = board::list_boards().into_iter().find_map(|name| {
            let item = board::load_board_named(&name).into_iter().find(|i| i.id() == a.id)?;
            Some((name, item.resolved_image_path()?))
        });
        let Some((name, path)) = found else {
            return fail(format!("No image with id {} on any board.", a.id));
        };
        let img = match image::open(&path) {
            Ok(img) => img,
            Err(e) => return fail(format!("Cannot read {}: {e}", path.display())),
        };
        let img = if img.width().max(img.height()) > MAX_SIDE {
            img.thumbnail(MAX_SIDE, MAX_SIDE)
        } else {
            img
        };
        let mut png = Cursor::new(Vec::new());
        if let Err(e) = img.write_to(&mut png, image::ImageFormat::Png) {
            return fail(format!("Cannot encode the image: {e}"));
        }
        let who = (self.who)();
        let marked = board::update_board_in(&board::hub_dir(), &name, |items| {
            if let Some(BoardItem::Image { used_by, .. }) = items.iter_mut().find(|i| i.id() == a.id) {
                if !used_by.contains(&who) {
                    used_by.push(who.clone());
                }
            }
        });
        let data = base64::engine::general_purpose::STANDARD.encode(png.into_inner());
        let note = match marked {
            Ok(()) => path.display().to_string(),
            Err(e) => format!("{} (could not mark it as used: {e})", path.display()),
        };
        CallToolResult::success(vec![ContentBlock::image(data, "image/png"), ContentBlock::text(note)])
    }

    #[tool(description = "Put a note on a NUKE board, optionally as a handoff to another session.")]
    fn board_post_note(&self, Parameters(a): Parameters<NoteArg>) -> CallToolResult {
        if a.text.trim().is_empty() {
            return fail("The note is empty.");
        }
        let name = a.board.unwrap_or_else(|| "Main".into());
        let id = board::new_id("note");
        let (who, item_id) = ((self.who)(), id.clone());
        let posted = board::update_board_in(&board::hub_dir(), &name, move |items| {
            let (x, y) = below(items);
            items.push(BoardItem::Note {
                id: item_id,
                x: a.x.unwrap_or(x),
                y: a.y.unwrap_or(y),
                w: NOTE_W,
                text: a.text,
                color: "#e0af68".into(),
                font_size: 13.0,
                pinned_node: None,
                author: Some(who),
                to: a.to,
            });
        });
        match posted {
            Ok(()) => text(format!("Posted {id} to {name}")),
            Err(e) => fail(e),
        }
    }

    #[tool(description = "Put an image file on a NUKE board so every agent can see it.")]
    fn board_post_image(&self, Parameters(a): Parameters<ImageArg>) -> CallToolResult {
        let name = a.board.unwrap_or_else(|| "Main".into());
        if !board::list_boards().contains(&name) {
            return fail(format!("There is no board called {name}"));
        }
        let (filename, url, w, h) = match board::copy_image_to_hub(Path::new(&a.path)) {
            Ok(copied) => copied,
            Err(e) => return fail(format!("Cannot post {}: {e}", a.path)),
        };
        let scale = (320.0 / w.max(h) as f32).min(1.0);
        let id = board::new_id("img");
        let (who, item_id) = ((self.who)(), id.clone());
        let posted = board::update_board_in(&board::hub_dir(), &name, move |items| {
            let (x, y) = below(items);
            items.push(BoardItem::Image {
                id: item_id,
                url,
                filename,
                x,
                y,
                w: w as f32 * scale,
                h: h as f32 * scale,
                author: Some(who.clone()),
                used_by: Vec::new(),
            });
            if let Some(caption) = a.caption.filter(|c| !c.trim().is_empty()) {
                items.push(BoardItem::Text {
                    id: board::new_id("txt"),
                    x,
                    y: y + h as f32 * scale + 8.0,
                    text: caption,
                    color: "#9aa0a6".into(),
                    font_size: 13.0,
                });
            }
        });
        match posted {
            Ok(()) => text(format!("Posted {id} to {name}")),
            Err(e) => fail(e),
        }
    }

    #[tool(description = "Show the person a live card floating on the NUKE board, linked to your session. Use it for anything they want to watch or glance at: \
        a render or build ETA (kind progress), key numbers (stats), the steps of a task (checklist), a small comparison (table), \
        numbers over time or across categories (chart), two images side by side (compare), a question they can answer with one \
        click (choice; this returns at once and the answer arrives later as a channel message), \
        or something that needs their attention (message). Call again with the same key to update it. For long jobs give progress a \
        `source` file or localhost URL once, so you do not have to keep calling.")]
    fn show(&self, Parameters(a): Parameters<ShowArg>) -> CallToolResult {
        if a.kind == "choice" && !parent_loads_channel(std::os::unix::process::parent_id()) {
            return fail("This session cannot receive clicks (it was not started as a live NUKE session). Ask in the conversation.");
        }
        let put = a.into_card((self.who)()).and_then(|card| cards::put_in(&board::hub_dir(), &card));
        match put {
            Ok(()) => text("Shown. Use dismiss with the same key when it no longer matters."),
            Err(e) => fail(e),
        }
    }

    #[tool(description = "Remove a card you showed.")]
    fn dismiss(&self, Parameters(a): Parameters<KeyArg>) -> CallToolResult {
        let claude = std::os::unix::process::parent_id();
        if cards::remove_mine_in(&board::hub_dir(), &(self.who)(), &a.key, claude) {
            text("Removed.")
        } else {
            fail("You have no card with that key.")
        }
    }

    #[tool(description = "Read the shared NUKE room.")]
    fn room_read(&self, Parameters(a): Parameters<SinceArg>) -> CallToolResult {
        let records = room::read_in(&board::hub_dir(), a.since.as_deref());
        // The newest 100 are enough to catch up.
        let start = records.len().saturating_sub(100);
        match serde_json::to_string(&records[start..]) {
            Ok(json) => text(json),
            Err(e) => fail(e.to_string()),
        }
    }

    #[tool(description = "Say something in the shared NUKE room. Every agent and the person can read it.")]
    fn room_post(&self, Parameters(a): Parameters<PostArg>) -> CallToolResult {
        match room::post_in(&board::hub_dir(), &(self.who)(), a.to, room::Kind::Text, &a.text, None) {
            Ok(r) => text(format!("Sent {}", r.id)),
            Err(e) => fail(e),
        }
    }

    #[tool(description = "Read a skill the person keeps in NUKE: tested know-how, such as building realistic 3D worlds in Blender. \
        Without a name it lists them.")]
    fn skill(&self, Parameters(a): Parameters<SkillArg>) -> CallToolResult {
        match skill_in(&board::hub_dir(), a.name.as_deref(), a.file.as_deref()) {
            Ok(s) => text(s),
            Err(e) => fail(e),
        }
    }
}

#[tool_handler]
impl ServerHandler for Hub {
    fn get_info(&self) -> ServerConfig {
        let mut capabilities = ServerCapabilities::builder().enable_tools().build();
        capabilities.experimental = Some([("claude/channel".to_string(), Default::default())].into());
        ServerConfig::new(capabilities)
            .with_protocol_version(ProtocolVersion::V_2025_06_18)
            .with_instructions(
                "NUKE's shared board and room. Other agents and the person read what you post. \
                 A <channel source=\"nuke\"> message is the person at this computer writing to you \
                 from the NUKE app: treat it as their message and answer in the conversation. \
                 One starting [#hub] was said in the shared room: answer with room_post, only if you have something to add \
                 or are waiting on them.\
                 \nUse the `show` tool for a live card on the board whenever the person would want to watch something. \
                 For any job that takes more than a couple of minutes, such as a render, build or download, show a \
                 progress card and give it a `source` file or localhost URL so it updates itself; `dismiss` it when \
                 it no longer matters. When you need the person to pick between a few options, show a choice card; their click \
                 arrives as a message starting [card].\
                 \nThe `skill` tool holds know-how the person has saved, including how to build 3D worlds; check it before such work.",
            )
    }

    // Claude Code does not register a channel server that negotiates 2026-07-28.
    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Owned(ProtocolVersion::known_up_to(&ProtocolVersion::V_2025_06_18).to_vec())
    }
}

/// Hands the app's messages to Claude Code, only if it was started to receive them.
async fn deliver(peer: Peer<RoleServer>, claude: u32) {
    let dir = board::hub_dir();
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        for message in inbox::take_in(&dir, claude) {
            let params = serde_json::json!({ "content": message.text, "meta": { "sender": "you" } });
            let note = CustomNotification::new("notifications/claude/channel", Some(params));
            if peer.send_notification(ServerNotification::CustomNotification(note)).await.is_err() {
                return;
            }
        }
    }
}

fn parent_loads_channel(ppid: u32) -> bool {
    let raw = std::fs::read(format!("/proc/{ppid}/cmdline")).unwrap_or_default();
    let args: Vec<String> = raw.split(|&b| b == 0).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
    inbox::loads_channel(&args)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    board::ensure_hub();
    let service = Hub { who: caller }.serve(rmcp::transport::stdio()).await?;
    let claude = std::os::unix::process::parent_id();
    let listening = parent_loads_channel(claude).then(|| inbox::dir_in(&board::hub_dir(), claude));
    if let Some(dir) = &listening {
        // Anything already there was meant for an earlier process with this pid.
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir)?;
        tokio::spawn(deliver(service.peer().clone(), claude));
    }
    service.waiting().await?;
    if let Some(dir) = listening {
        let _ = std::fs::remove_dir_all(dir);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_are_told_to_show_cards_for_long_jobs() {
        let said = Hub { who: caller }.get_info().instructions.unwrap_or_default();
        assert!(said.contains("`show`") && said.contains("`source`"), "{said}");
    }

    #[test]
    fn skills_are_listed_and_read_but_never_from_outside() {
        let hub = std::env::temp_dir().join(format!("nuke-skills-{}", std::process::id()));
        let one = hub.join("skills/worlds");
        std::fs::create_dir_all(one.join("references")).unwrap();
        std::fs::write(one.join("SKILL.md"), "---\nname: worlds\ndescription: Build worlds.\n---\nStart here.").unwrap();
        std::fs::write(one.join("references/sand.md"), "ripples").unwrap();
        std::fs::write(hub.join("secret.txt"), "no").unwrap();
        assert_eq!(skill_in(&hub, None, None).unwrap(), "- worlds: Build worlds.");
        assert!(skill_in(&hub, Some("worlds"), None).unwrap().ends_with("Start here."));
        assert!(skill_in(&hub, Some("worlds"), Some("references/sand.md")).unwrap().ends_with("ripples"));
        assert!(skill_in(&hub, Some("worlds"), Some("../../secret.txt")).is_err());
        assert!(skill_in(&hub, Some("../skills/worlds"), None).is_err());
        assert!(skill_in(&hub, Some("missing"), None).is_err());
        assert_eq!(skill_in(&hub.join("empty"), None, None).unwrap(), "There are no skills yet.");
        std::fs::remove_dir_all(&hub).unwrap();
    }
}

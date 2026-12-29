//! Live sessions: interactive Claude in a detached tmux session, so it runs without a
//! window and still receives messages (`--bg` drops them).

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// NUKE's own tmux server, apart from the person's sessions.
pub const SOCKET: &str = "nuke";
/// The size of a session's terminal when nothing is showing it.
pub const COLS: usize = 200;
pub const LINES: usize = 50;
const CHANNEL: &str = "server:nuke";
/// What `start` says when all went well.
pub const STARTED: &str = "Live session started.";
const DIALOG_WAIT: Duration = Duration::from_secs(30);

pub fn claude_args(remote_control: bool, name: &str, prompt: &str) -> Vec<String> {
    let mut args = vec!["--dangerously-load-development-channels".to_string(), CHANNEL.to_string()];
    if remote_control {
        args.push("--remote-control".into());
        if !name.is_empty() {
            args.push(name.into());
        }
    }
    if !prompt.is_empty() {
        // `--` so neither list flag above swallows the prompt.
        args.push("--".into());
        args.push(prompt.into());
    }
    args
}

/// Whether the screen shows the development-channel warning for `nuke` alone, with
/// "I am using this for local development" highlighted. NUKE presses Enter on nothing else.
pub fn is_channel_warning(screen: &str) -> bool {
    let line = |wanted: &str| screen.lines().any(|l| l.trim() == wanted);
    line("WARNING: Loading development channels")
        && line("Channels: server:nuke")
        && line("❯ 1. I am using this for local development")
}

fn tmux(socket: &str) -> Command {
    let mut cmd = Command::new("tmux");
    // No user config: plugins such as tmux-continuum would restore the person's saved
    // sessions into this server.
    cmd.args(["-L", socket, "-f", "/dev/null"]).stdin(Stdio::null());
    cmd
}

fn output(cmd: &mut Command) -> Option<String> {
    let out = cmd.output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Starts `program` in a detached session and answers the channel warning. Blocks for up
/// to half a minute, so call it off the UI thread. Returns what to tell the person.
pub fn start(socket: &str, session: &str, cwd: &Path, program: &Path, args: &[String]) -> Result<String, String> {
    let mut cmd = tmux(socket);
    let (x, y) = (COLS.to_string(), LINES.to_string());
    cmd.args(["new-session", "-d", "-x", &x, "-y", &y, "-s", session, "-c"]).arg(cwd);
    if let Some(hub) = std::env::var_os("NUKE_HUB_DIR") {
        let mut pair = std::ffi::OsString::from("NUKE_HUB_DIR=");
        pair.push(hub);
        cmd.arg("-e").arg(pair);
    }
    cmd.arg("--").arg(program).args(args);
    let out = cmd.output().map_err(|e| ["tmux did not start: ", &e.to_string()].concat())?;
    if !out.status.success() {
        return Err(["tmux: ", String::from_utf8_lossy(&out.stderr).trim()].concat());
    }
    let deadline = Instant::now() + DIALOG_WAIT;
    while Instant::now() < deadline {
        thread::sleep(Duration::from_millis(300));
        let Some(screen) = output(tmux(socket).args(["capture-pane", "-p", "-t", session])) else {
            return Err("Claude exited as soon as it started.".into());
        };
        if is_channel_warning(&screen) {
            output(tmux(socket).args(["send-keys", "-t", session, "Enter"]));
            return Ok(STARTED.into());
        }
    }
    Ok(["Started, but it is asking something. Run: tmux -L ", socket, " attach -t ", session].concat())
}

/// The session whose pane runs `pid` (or one of its parents), and its attached client if any.
pub fn session_of(socket: &str, pid: i32) -> Option<(String, Option<i32>)> {
    let panes = output(tmux(socket).args(["list-panes", "-a", "-F", "#{pane_pid} #{session_name}"]))?;
    let mut current = pid;
    for _ in 0..4 {
        let found = panes.lines().find_map(|l| {
            let (pane, name) = l.split_once(' ')?;
            (pane.parse() == Ok(current)).then(|| name.to_string())
        });
        if let Some(name) = found {
            let clients = output(tmux(socket).args(["list-clients", "-t", &name, "-F", "#{client_pid}"]));
            let client = clients.and_then(|c| c.lines().next()?.parse().ok());
            return Some((name, client));
        }
        let stat = std::fs::read_to_string(["/proc/", &current.to_string(), "/stat"].concat()).ok()?;
        current = stat.rsplit_once(") ")?.1.split(' ').nth(1)?.parse().ok()?;
    }
    None
}

/// The draft as a slash command: `/name`, then any arguments. A path such as `/home/x` is
/// not one.
pub fn command_of(draft: &str) -> Option<&str> {
    let command = draft.trim();
    let name = command.strip_prefix('/')?.split(char::is_whitespace).next()?;
    let named = name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_:.".contains(c));
    named.then_some(command)
}

/// The text of a captured line, each character marked if it is dim or inverse.
fn styled(line: &str) -> Vec<(char, bool)> {
    let mut out = Vec::new();
    let (mut dim, mut inverse) = (false, false);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push((c, dim || inverse));
            continue;
        }
        if chars.next() != Some('[') {
            continue;
        }
        let mut params = String::new();
        let end = chars.by_ref().find(|c| {
            let last = c.is_ascii_alphabetic();
            if !last {
                params.push(*c);
            }
            last
        });
        if end != Some('m') {
            continue;
        }
        let mut params = params.split(';');
        while let Some(p) = params.next() {
            match p {
                "" | "0" => (dim, inverse) = (false, false),
                "2" => dim = true,
                "22" => dim = false,
                "7" => inverse = true,
                "27" => inverse = false,
                // A colour: its numbers are not styles.
                "38" | "48" => {
                    let skip = if params.next() == Some("5") { 1 } else { 3 };
                    params.by_ref().take(skip).for_each(drop);
                }
                _ => {}
            }
        }
    }
    out
}

/// Whether the screen shows Claude's message box, empty, with the cursor in it. Anything
/// else (a permission prompt, a menu, half-typed text) must not get an Enter.
pub fn box_is_empty(screen: &str, cursor: (usize, usize)) -> bool {
    let lines: Vec<Vec<(char, bool)>> = screen.lines().map(styled).collect();
    let (x, y) = cursor;
    let rule = |i: usize| lines.get(i).and_then(|l| l.first()).is_some_and(|c| c.0 == '─');
    let Some(line) = lines.get(y) else { return false };
    x == 2
        && y > 0
        && rule(y - 1)
        && rule(y + 1)
        && line.first().is_some_and(|c| c.0 == '❯')
        // Only a greyed suggestion may follow.
        && line.iter().skip(1).all(|&(c, faint)| faint || c.is_whitespace())
}

fn look(socket: &str, session: &str) -> Option<(String, (usize, usize))> {
    let screen = output(tmux(socket).args(["capture-pane", "-p", "-e", "-t", session]))?;
    let at = output(tmux(socket).args(["display-message", "-p", "-t", session, "#{cursor_x} #{cursor_y}"]))?;
    let (x, y) = at.trim().split_once(' ')?;
    Some((screen, (x.parse().ok()?, y.parse().ok()?)))
}

/// The visible screen with its colours, and where the cursor is.
pub fn screen(socket: &str, session: &str) -> Option<(String, (usize, usize))> {
    look(socket, session)
}

pub fn send_key(socket: &str, session: &str, key: &str) {
    output(tmux(socket).args(["send-keys", "-t", session, key]));
}

pub fn send_text(socket: &str, session: &str, text: &str) {
    if text.contains('\n') {
        let _ = paste(socket, session, text);
    } else {
        output(tmux(socket).args(["send-keys", "-t", session, "-l", "--", text]));
    }
}

/// Whether a terminal window is looking at the session.
pub fn attached(socket: &str, session: &str) -> bool {
    output(tmux(socket).args(["list-clients", "-t", session])).is_some_and(|c| !c.trim().is_empty())
}

pub fn resize(socket: &str, session: &str, cols: usize, rows: usize) {
    let (x, y) = (cols.to_string(), rows.to_string());
    output(tmux(socket).args(["resize-window", "-t", session, "-x", &x, "-y", &y]));
}

/// Gives the terminal its usual size back. `resize` pins it, so the pin is removed too.
pub fn restore_size(socket: &str, session: &str) {
    resize(socket, session, COLS, LINES);
    output(tmux(socket).args(["set-window-option", "-u", "-t", session, "window-size"]));
}

pub fn ready_for_command(socket: &str, session: &str) -> bool {
    look(socket, session).is_some_and(|(screen, cursor)| box_is_empty(&screen, cursor))
}

/// What a command did, as far as the screen shows.
#[derive(Debug, PartialEq)]
pub enum Typed {
    /// The message box is back; holds the command's reply line, if it printed one.
    Done(Option<String>),
    /// Something else took over the screen, such as a picker or a question.
    Menu,
    /// The name is not a whole command, so nothing was run; holds the one Claude offered.
    Suggests(String),
}

/// The command Enter would run in place of `command`: the highlighted, indented entry of
/// the suggestion list, when it names something else.
fn suggestion(screen: &str, command: &str) -> Option<String> {
    let typed = command.split(char::is_whitespace).next()?;
    let offered = screen.lines().find_map(|l| {
        let text: String = styled(l).into_iter().map(|c| c.0).collect();
        let entry = text.strip_prefix(' ')?.trim_start().strip_prefix("❯ ")?;
        entry.starts_with('/').then(|| entry.split(' ').next().map(str::to_string))?
    })?;
    (offered != typed).then_some(offered)
}

/// The `⎿` line under the newest echo of `command`.
fn reply_to(screen: &str, command: &str) -> Option<String> {
    let lines: Vec<String> = screen.lines().map(|l| styled(l).into_iter().map(|c| c.0).collect()).collect();
    let echo = ["❯ ", command.lines().next()?].concat();
    let at = lines.iter().rposition(|l| l.replace('\u{a0}', " ").trim_end() == echo)?;
    let reply = lines.get(at + 1)?.trim().strip_prefix('⎿')?.trim();
    (!reply.is_empty()).then(|| reply.to_string())
}

fn paste(socket: &str, session: &str, text: &str) -> Result<(), String> {
    let failed = || "Could not paste into the session.".to_string();
    let mut load = tmux(socket)
        .args(["load-buffer", "-b", "nuke", "-"])
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|_| failed())?;
    let wrote = load.stdin.take().is_some_and(|mut pipe| pipe.write_all(text.as_bytes()).is_ok());
    if !load.wait().is_ok_and(|s| s.success()) || !wrote {
        return Err(failed());
    }
    // `-p` brackets the paste, `-d` drops the buffer afterwards.
    output(tmux(socket).args(["paste-buffer", "-p", "-d", "-b", "nuke", "-t", session])).map(drop).ok_or_else(failed)
}

/// Types `command` into the session and presses Enter. Call only after
/// `ready_for_command`, and off the UI thread.
pub fn type_command(socket: &str, session: &str, command: &str) -> Result<Typed, String> {
    let send = |args: &[&str]| {
        output(tmux(socket).args(["send-keys", "-t", session]).args(args)).ok_or("The session has ended.")
    };
    // The space closes the suggestion list after a whole name.
    let typed = [command, " "].concat();
    if command.contains('\n') {
        // Pasted, so that a new line does not send what is there so far.
        paste(socket, session, &typed)?;
    } else {
        send(&["-l", "--", &typed])?;
    }
    thread::sleep(Duration::from_millis(500));
    let (screen, _) = look(socket, session).ok_or("The session has ended.")?;
    if let Some(offered) = suggestion(&screen, command) {
        // Ctrl+U takes back only what was just typed.
        send(&["C-u"])?;
        return Ok(Typed::Suggests(offered));
    }
    send(&["Enter"])?;
    thread::sleep(Duration::from_millis(1500));
    let (screen, cursor) = look(socket, session).ok_or("The session has ended.")?;
    Ok(match box_is_empty(&screen, cursor) {
        true => Typed::Done(reply_to(&screen, command).or_else(|| {
            let unknown = ["Unknown command: ", command.split(' ').next()?].concat();
            screen.contains(&unknown).then_some(unknown)
        })),
        false => Typed::Menu,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WARNING: &str = "  WARNING: Loading development channels\n  --dangerously-load-development-channels is for local channel development only.\n  Channels: server:nuke\n  ❯ 1. I am using this for local development\n    2. Exit\n";

    #[test]
    fn a_command_is_one_line_naming_a_command() {
        assert_eq!(command_of(" /model opus "), Some("/model opus"));
        assert_eq!(command_of("/mcp__nuke__x"), Some("/mcp__nuke__x"));
        assert_eq!(command_of("/plan one\ntwo"), Some("/plan one\ntwo"));
        for not in ["/home/x/file", "hello /model", "/", "// a comment", "/*"] {
            assert_eq!(command_of(not), None, "{not}");
        }
    }

    const RULE: &str = "\x1b[38;5;244m────────\x1b[39m";

    fn screen(prompt: &str) -> String {
        [RULE, prompt, RULE, "  auto mode on"].join("\n")
    }

    #[test]
    fn only_an_empty_message_box_takes_a_command() {
        assert!(box_is_empty(&screen("❯\u{a0}"), (2, 1)));
        assert!(box_is_empty(&screen("❯\u{a0}\x1b[2mremove the coral\x1b[0m"), (2, 1)));
        assert!(box_is_empty(&screen("❯\u{a0}\x1b[7mT\x1b[0;2mry this\x1b[0m"), (2, 1)));
        assert!(!box_is_empty(&screen("❯\u{a0}half typed"), (12, 1)));
        assert!(!box_is_empty(&screen("❯\u{a0}half typed"), (2, 1)), "cursor moved home");
        assert!(!box_is_empty(&screen("❯\u{a0}\x1b[38;5;2mcoloured\x1b[0m"), (2, 1)));
        assert!(!box_is_empty("Do you want to proceed?\n❯ 1. Yes\n  2. No\n", (2, 1)));
    }

    #[test]
    fn a_half_typed_name_is_not_run_as_the_suggestion() {
        let list = "  ❯ /context   Show what fills the context\n    /context-engineering\n❯\u{a0}/contex";
        assert_eq!(suggestion(list, "/contex").as_deref(), Some("/context"));
        assert_eq!(suggestion(list, "/context all"), None);
        assert_eq!(suggestion("❯ /context\n  ⎿  Context usage\n❯\u{a0}/zz", "/zz"), None, "history is not a list");
    }

    #[test]
    fn the_reply_is_the_line_under_the_echo() {
        let said = "❯ /model opus\n  ⎿  Set model to Opus\n";
        assert_eq!(reply_to(said, "/model opus").as_deref(), Some("Set model to Opus"));
        assert_eq!(reply_to(said, "/compact"), None);
    }

    #[test]
    fn only_the_nuke_warning_is_answered() {
        assert!(is_channel_warning(WARNING));
        assert!(!is_channel_warning(&WARNING.replace("server:nuke", "server:nuke, server:other")));
        assert!(!is_channel_warning(&WARNING.replace("❯ 1.", "  1.")));
        assert!(!is_channel_warning("Do you trust the files in this folder?\n❯ 1. Yes, proceed"));
        assert_eq!(claude_args(true, "", "hi")[2..], ["--remote-control", "--", "hi"]);
    }

    /// Runs a stand-in that prints the warning and records whether Enter arrived.
    #[test]
    fn presses_enter_in_a_detached_session() {
        if Command::new("tmux").arg("-V").output().is_err() {
            return;
        }
        let id = nuke_desktop::board::new_id("nuke-test");
        let dir = std::env::temp_dir().join(&id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("screen"), WARNING).unwrap();
        let args = ["-c".to_string(), "cat screen; read x; echo ok > pressed; sleep 30".to_string()];
        let said = start(&id, "s", &dir, Path::new("/bin/sh"), &args).unwrap();
        assert_eq!(said, "Live session started.");
        thread::sleep(Duration::from_millis(500));
        assert!(dir.join("pressed").exists());
        let pane = output(tmux(&id).args(["list-panes", "-a", "-F", "#{pane_pid}"])).unwrap();
        assert_eq!(session_of(&id, pane.trim().parse().unwrap()), Some(("s".to_string(), None)));
        output(tmux(&id).arg("kill-server"));
        let _ = std::fs::remove_dir_all(dir);
    }
}

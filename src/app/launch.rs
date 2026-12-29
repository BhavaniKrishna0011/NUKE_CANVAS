//! Live sessions: interactive Claude in a detached tmux session, so it runs without a
//! window and still receives messages (`--bg` drops them).

use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// NUKE's own tmux server, apart from the person's sessions.
pub const SOCKET: &str = "nuke";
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
    cmd.args(["new-session", "-d", "-x", "200", "-y", "50", "-s", session, "-c"]).arg(cwd);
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

#[cfg(test)]
mod tests {
    use super::*;

    const WARNING: &str = "  WARNING: Loading development channels\n  --dangerously-load-development-channels is for local channel development only.\n  Channels: server:nuke\n  ❯ 1. I am using this for local development\n    2. Exit\n";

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

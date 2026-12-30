//! Who a `# hub` message goes to, and which parts of a session's chat belong to the hub.

use crate::chat::{Part, Tool, Turn};
use crate::proc_scan::{AgentStatus, ClaudeInfo};
use std::collections::HashSet;

const TAG: &str = "[#hub] ";
/// Sent with every hub message, so sessions started before this change follow it too.
const HOW: &str = "\n\n[Answer in the hub, not here: call room_post only if you have something to add or are waiting \
on the person. Either way, end your reply here with exactly (nothing for #hub).]";
const QUIET: &str = "(nothing for #hub)";

/// The marker a session ends a hub exchange with; never worth showing.
pub fn is_quiet(text: &str) -> bool {
    text.contains(QUIET)
}

pub fn outgoing(text: &str) -> String {
    [TAG, text, HOW].concat()
}

/// The sessions a message reaches, and the line saying so.
pub fn recipients(claudes: &[ClaudeInfo], text: &str) -> (Vec<u32>, String) {
    let members: Vec<_> = claudes.iter().map(|c| (c.pid as u32, c.agent_name.as_str(), c.live, c.session.status)).collect();
    pick(&members, text)
}

/// The names written after an `@`. Where one name starts another, the longest that fits wins.
fn mentions<'a>(text: &str, names: impl Iterator<Item = &'a str> + Clone) -> HashSet<&'a str> {
    let word = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    let ends = |after: &str| {
        let mut chars = after.chars();
        match chars.next() {
            // A full stop ends a sentence unless more of a name follows.
            Some('.') => !chars.next().is_some_and(word),
            next => !next.is_some_and(word),
        }
    };
    text.match_indices('@')
        .filter_map(|(at, _)| {
            let rest = &text[at + 1..];
            names
                .clone()
                .filter(|n| !n.is_empty() && rest.strip_prefix(n).is_some_and(ends))
                .max_by_key(|n| n.len())
        })
        .collect()
}

fn pick(members: &[(u32, &str, bool, AgentStatus)], text: &str) -> (Vec<u32>, String) {
    let named = mentions(text, members.iter().map(|m| m.1));
    let (mut pids, mut to, mut deaf, mut idle) = (Vec::new(), Vec::new(), Vec::new(), 0);
    for &(pid, name, live, status) in members {
        let mentioned = named.contains(name);
        let active = matches!(status, AgentStatus::Working | AgentStatus::Waiting);
        match (mentioned || active, live) {
            (true, true) => {
                pids.push(pid);
                to.push(name);
            }
            (true, false) => deaf.push(name),
            _ => idle += 1,
        }
    }
    let mut note = match to.is_empty() {
        true => "Nobody is working right now".to_string(),
        false => ["Sent to ", &to.join(", ")].concat(),
    };
    if !deaf.is_empty() {
        note.push_str(&[" · ", &deaf.join(", "), " is read-only and did not get it"].concat());
    }
    if idle > 0 {
        note.push_str(&[" · ", &idle.to_string(), " idle"].concat());
    }
    (pids, note)
}

#[derive(Debug, PartialEq)]
pub enum Item {
    Turn(Turn),
    /// The session answered in the hub.
    Replied,
}

/// Nothing but talking to the room: safe to leave out of the session's chat.
fn only_hub(tools: &[&Tool]) -> bool {
    tools.iter().all(|t| t.name.ends_with("__room_post") || t.name.ends_with("__room_read") || t.name == "ToolSearch")
}

/// A session's chat without its finished hub exchanges.
pub fn session_view(turns: &[Turn]) -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    for turn in turns {
        match turn {
            Turn::User { ts, text, images, from_nuke } => {
                let text = text.split(HOW).next().unwrap_or(text).to_string();
                out.push(Item::Turn(Turn::User { ts: *ts, text, images: *images, from_nuke: *from_nuke }));
            }
            Turn::Assistant { ts, parts, board, files } => {
                let mut quiet = false;
                let mut said = false;
                let mut tools = Vec::new();
                let mut kept = Vec::new();
                for part in parts {
                    match part {
                        Part::Text(t) => {
                            quiet |= t.contains(QUIET);
                            let t = t.replace(QUIET, "").trim().to_string();
                            if !t.is_empty() {
                                said = true;
                                kept.push(Part::Text(t));
                            }
                        }
                        Part::Tool(t) => {
                            tools.push(t.as_ref());
                            kept.push(part.clone());
                        }
                    }
                }
                let replied = tools.iter().any(|t| t.name.ends_with("__room_post"));
                let asked = matches!(out.last(), Some(Item::Turn(Turn::User { text, .. })) if text.starts_with(TAG));
                let pure = only_hub(&tools) && board.is_empty() && files.is_empty();
                // Hidden once dealt with: replied in the hub, or said it had nothing.
                if asked && (replied || (quiet && !said)) {
                    out.pop();
                    if pure {
                        if replied {
                            out.push(Item::Replied);
                        }
                        continue;
                    }
                } else if quiet && kept.is_empty() && board.is_empty() && files.is_empty() {
                    continue;
                }
                out.push(Item::Turn(Turn::Assistant { ts: *ts, parts: kept, board: board.clone(), files: files.clone() }));
            }
            Turn::Command { .. } | Turn::Compacted { .. } => {
                out.push(Item::Turn(turn.clone()));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked() -> Turn {
        Turn::User { ts: 1, text: outgoing("status?"), images: 0, from_nuke: true }
    }

    fn answer(text: &[&str], tools: &[&str]) -> Turn {
        Turn::Assistant {
            ts: 2,
            parts: tools
                .iter()
                .map(|n| Part::Tool(Tool { name: n.to_string(), ..Default::default() }.into()))
                .chain(text.iter().map(|t| Part::Text(t.to_string())))
                .collect(),
            board: Vec::new(),
            files: Vec::new(),
        }
    }

    #[test]
    fn only_working_waiting_and_mentioned_sessions_get_it() {
        use AgentStatus::{Idle, Waiting, Working};
        let members = [(1, "a", true, Working), (2, "b", true, Idle), (3, "c", true, Waiting), (4, "d", false, Working)];
        let (pids, note) = pick(&members, "hi");
        assert_eq!(pids, [1, 3]);
        assert_eq!(note, "Sent to a, c · d is read-only and did not get it · 1 idle");
        assert_eq!(pick(&members, "@b hi").0, [1, 2, 3]);
        assert_eq!(pick(&members[1..2], "hi").1, "Nobody is working right now · 1 idle");
    }

    #[test]
    fn a_hub_exchange_is_hidden_once_dealt_with() {
        assert_eq!(session_view(&[asked(), answer(&[QUIET], &["mcp__nuke__room_post"])]), [Item::Replied]);
        assert_eq!(session_view(&[asked(), answer(&[QUIET], &[])]), []);
    }

    #[test]
    fn an_answer_in_the_wrong_place_and_other_work_stay() {
        // Not answered yet, or answered in the chat.
        assert_eq!(session_view(&[asked()]).len(), 1);
        assert_eq!(session_view(&[asked(), answer(&["All good."], &[])]).len(), 2);
        // Replied in the middle of other work: the question goes, the work stays.
        let view = session_view(&[asked(), answer(&["Built."], &["Bash", "mcp__nuke__room_post"])]);
        let [Item::Turn(Turn::Assistant { parts, .. })] = &view[..] else { panic!() };
        assert!(matches!(&parts[..], [Part::Tool(_), Part::Tool(_), Part::Text(t)] if t == "Built."));
    }

    #[test]
    fn a_mention_names_one_session_not_its_prefixes() {
        use AgentStatus::Idle;
        let members = [(1, "api", true, Idle), (2, "api-worker", true, Idle), (3, "NUKE", true, Idle), (4, "NUKE redesign", true, Idle)];
        assert_eq!(pick(&members, "@api-worker go").0, [2]);
        assert_eq!(pick(&members, "ask @api.").0, [1]);
        assert_eq!(pick(&members, "@NUKE redesign look").0, [4]);
        assert_eq!(pick(&members, "@NUKE, @api").0, [1, 3]);
        assert_eq!(pick(&members, "@apix").0, [] as [u32; 0]);
    }
}

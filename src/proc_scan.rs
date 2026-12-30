use chrono::{DateTime, Local, Utc};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentStatus {
    Working,
    Waiting,
    Idle,
    #[default]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitInfo {
    pub toplevel: String,
    pub branch: String,
    pub dirty_count: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TokenUsage {
    pub model: String,
    pub input_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub output_tokens: u64,
}

impl TokenUsage {
    pub fn context_tokens(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.cache_read_input_tokens)
            .saturating_add(self.cache_creation_input_tokens)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SharedFolderInfo {
    pub toplevel: String,
    pub session_names: Vec<String>,
    pub primary_node_id: String,
}

#[derive(Clone, Debug, Default)]
pub struct MemoryInfo {
    pub total_gb: f32,
    pub used_gb: f32,
    pub pct: f32,
}

#[derive(Clone, Debug, Default)]
pub struct ActionItem {
    pub name: String,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct ClaudeSession {
    pub title: String,
    pub last_prompt: String,
    pub latest_action: String,
    pub last_ago: String,
    pub recent_actions: Vec<ActionItem>,
    pub status: AgentStatus,
    pub status_updated_at_ms: Option<f64>,
    pub status_duration_secs: Option<f64>,
    pub waiting_for: String,
    pub usage: Option<TokenUsage>,
    pub tail_lines: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ChildProc {
    pub pid: i32,
    pub comm: String,
    pub label: String,
}

#[derive(Clone, Debug, Default)]
pub struct AgyInfo {
    pub pid: i32,
    pub ppid: i32,
    pub owner_claude_pid: Option<i32>,
    pub role: String, // "subagent" | "ide-hub" | "standalone-cli"
    pub cwd: String,
    pub display_name: String,
    pub uptime: String,
    pub cpu_pct: f32,
    pub mem_mb: f32,
    pub total_cpu_pct: f32,
    pub total_mem_mb: f32,
    pub cpu_hist: Vec<f32>,
    pub status: AgentStatus,
    pub status_duration_secs: Option<f64>,
    pub running_cmd: Option<String>,
    pub git: Option<GitInfo>,
    pub collisions: Vec<String>,
    pub prompt: String,
    pub cmdline: String,
    pub latest_action: String,
    pub last_ago: String,
    pub tail_lines: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ClaudeInfo {
    pub pid: i32,
    pub ppid: i32,
    pub job_id: String,
    pub cwd: String,
    pub display_name: String,
    pub uptime: String,
    pub cpu_pct: f32,
    pub mem_mb: f32,
    pub total_cpu_pct: f32,
    pub total_mem_mb: f32,
    pub cpu_hist: Vec<f32>,
    pub terminal: String,
    pub running_cmd: Option<String>,
    pub git: Option<GitInfo>,
    pub collisions: Vec<String>,
    pub session: ClaudeSession,
    /// The exact `.jsonl` for this session id; `None` rather than a guess.
    pub transcript: Option<PathBuf>,
    /// Started with the `nuke` channel and its `nuke-mcp` is running: messages arrive.
    pub live: bool,
    /// The name `nuke-mcp` signs this session's posts with.
    pub agent_name: String,
    pub agys: Vec<AgyInfo>,
    pub other_children: Vec<ChildProc>,
}

#[derive(Clone, Debug, Default)]
pub struct ProcRow {
    pub pid: i32,
    pub ppid: i32,
    pub comm: String,
    pub tag: String,
    pub cpu_pct: f32,
    pub mem_mb: f32,
    pub uptime: String,
    pub cmd: String,
}

#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
pub struct SystemState {
    pub timestamp: String,
    pub hostname: String,
    pub loadavg: [f32; 3],
    pub cpu_count: usize,
    pub memory: MemoryInfo,
    pub claude_count: usize,
    pub agy_count: usize,
    pub agy_managed_count: usize,
    pub agy_ide_count: usize,
    pub agy_cli_count: usize,
    pub total_procs: usize,
    pub claudes: Vec<ClaudeInfo>,
    pub orphan_agys: Vec<AgyInfo>,
    pub processes: Vec<ProcRow>,
    pub shared_folders: Vec<SharedFolderInfo>,
}

#[derive(Clone, Debug)]
struct RawProc {
    pid: i32,
    ppid: i32,
    comm: String,
    cmdline: Vec<String>,
    cmd: String,
    cwd: String,
    elapsed: f64,
    start_epoch: f64,
    cpu_pct: f32,
    mem_mb: f32,
}

#[derive(Clone, Debug)]
struct CachedGit {
    checked_at: f64,
    info: Option<GitInfo>,
}

pub struct ProcScanner {
    prev_ticks: HashMap<i32, (u64, f64)>,
    cpu_hist: HashMap<i32, Vec<f32>>,
    git_cache: HashMap<String, CachedGit>,
    clk_tck: f64,
    page_size: u64,
}

impl Default for ProcScanner {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcScanner {
    pub fn new() -> Self {
        Self {
            prev_ticks: HashMap::new(),
            cpu_hist: HashMap::new(),
            git_cache: HashMap::new(),
            clk_tck: 100.0,
            page_size: 4096,
        }
    }

    pub fn scan(&mut self) -> SystemState {
        let now = now_epoch();
        let sys_uptime = read_uptime();
        let mut raw_map: HashMap<i32, RawProc> = HashMap::new();
        let mut alive = HashSet::new();

        if let Ok(entries) = fs::read_dir("/proc") {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let s = name.to_string_lossy();
                if !s.chars().all(|c| c.is_ascii_digit()) {
                    continue;
                }
                let Ok(pid) = s.parse::<i32>() else { continue };
                let pdir = format!("/proc/{pid}");
                let Ok(stat_raw) = fs::read_to_string(format!("{pdir}/stat")) else { continue };
                let (Some(lp), Some(rp)) = (stat_raw.find('('), stat_raw.rfind(')')) else { continue };
                if rp <= lp {
                    continue;
                }
                let comm = stat_raw[lp + 1..rp].to_string();
                let rest: Vec<&str> = stat_raw[rp + 2..].split_whitespace().collect();
                if rest.len() < 22 {
                    continue;
                }
                if matches!(rest[0], "Z" | "X" | "x") {
                    continue;
                }
                let ppid = rest[1].parse::<i32>().unwrap_or(0);
                let utime = rest[11].parse::<u64>().unwrap_or(0);
                let stime = rest[12].parse::<u64>().unwrap_or(0);
                let starttime = rest[19].parse::<u64>().unwrap_or(0);
                let rss_pages = rest[21].parse::<u64>().unwrap_or(0);

                let cmdline: Vec<String> = fs::read(format!("{pdir}/cmdline"))
                    .unwrap_or_default()
                    .split(|&b| b == 0)
                    .filter(|seg| !seg.is_empty())
                    .map(|seg| String::from_utf8_lossy(seg).into_owned())
                    .collect();
                let cmd = if cmdline.is_empty() {
                    format!("[{comm}]")
                } else {
                    cmdline.join(" ")
                };
                let cwd = fs::read_link(format!("{pdir}/cwd"))
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();

                let elapsed = (sys_uptime - (starttime as f64 / self.clk_tck)).max(0.0);
                let ticks = utime.saturating_add(stime);
                let cpu_pct = if let Some((pticks, ptime)) = self.prev_ticks.get(&pid) {
                    let dt = (now - *ptime).max(0.001);
                    (((ticks.saturating_sub(*pticks) as f64) / self.clk_tck) / dt * 100.0) as f32
                } else {
                    (((ticks as f64) / self.clk_tck) / elapsed.max(1.0) * 100.0) as f32
                };
                self.prev_ticks.insert(pid, (ticks, now));
                alive.insert(pid);

                let mem_mb = ((rss_pages * self.page_size) as f64 / (1024.0 * 1024.0)) as f32;
                raw_map.insert(
                    pid,
                    RawProc {
                        pid,
                        ppid,
                        comm,
                        cmdline,
                        cmd,
                        cwd,
                        elapsed,
                        start_epoch: now - elapsed,
                        cpu_pct: (cpu_pct.min(9999.0) * 10.0).round() / 10.0,
                        mem_mb: (mem_mb * 10.0).round() / 10.0,
                    },
                );
            }
        }
        self.prev_ticks.retain(|pid, _| alive.contains(pid));

        let mut claude_pids: Vec<i32> = raw_map
            .values()
            .filter(|p| {
                if p.comm == "claude" {
                    // NUKE's own short-lived question for the command list.
                    if p.cmdline.iter().any(|a| a == crate::app::PROBE_SETTINGS) {
                        return false;
                    }
                    // Filter out viewer TUIs like `claude agents`, `claude attach <id>`, `claude logs <id>`
                    let first_arg = p.cmdline.get(1).map(|s| s.as_str());
                    if matches!(first_arg, Some("agents" | "attach" | "logs" | "stop" | "rm"))
                        && read_claude_session_meta(p.pid).is_none()
                    {
                        return false;
                    }
                    return true;
                }
                if p.comm == "claude.exe" && p.cmd.contains("bg-spare") && !p.cmd.contains("bg-pty-host") {
                    // Only show real claimed background sessions, never idle pre-warmed spares
                    if let Some(meta) = read_claude_session_meta(p.pid) {
                        return !meta.is_spare;
                    }
                    return false;
                }
                false
            })
            .map(|p| p.pid)
            .collect();
        claude_pids.sort();
        let claude_set: HashSet<i32> = claude_pids.iter().copied().collect();

        let mut agy_pids: Vec<i32> = raw_map
            .values()
            .filter(|p| p.comm == "agy")
            .map(|p| p.pid)
            .collect();
        agy_pids.sort();

        let agent_set: HashSet<i32> = claude_set.iter().chain(agy_pids.iter()).copied().collect();
        let mut children_map: HashMap<i32, Vec<i32>> = HashMap::new();
        for p in raw_map.values() {
            children_map.entry(p.ppid).or_default().push(p.pid);
        }

        let mut subtree_map: HashMap<i32, SubtreeMetrics> = HashMap::new();
        for &apid in &agent_set {
            let metrics = compute_subtree_metrics(apid, &raw_map, &children_map, &agent_set);
            let hist = self.cpu_hist.entry(apid).or_default();
            hist.push(metrics.total_cpu_pct);
            if hist.len() > 20 {
                let drop_n = hist.len() - 20;
                hist.drain(0..drop_n);
            }
            subtree_map.insert(apid, metrics);
        }
        self.cpu_hist.retain(|pid, _| alive.contains(pid));

        let now_ms = now * 1000.0;
        let mut claude_map: HashMap<i32, ClaudeInfo> = HashMap::new();
        let mut cwds_to_check: HashSet<String> = HashSet::new();

        for cpid in &claude_pids {
            let p = &raw_map[cpid];
            let is_bg = p.comm == "claude.exe";
            let chain = ancestors(*cpid, &raw_map);
            let terminal = if is_bg {
                "headless (bg)".to_string()
            } else {
                chain
                    .iter()
                    .filter(|&&a| a != *cpid)
                    .find_map(|a| {
                        let c = raw_map.get(a)?.comm.as_str();
                        if matches!(c, "kitty" | "alacritty" | "gnome-terminal" | "foot" | "wezterm" | "tmux" | "konsole") {
                            Some(c.to_string())
                        } else {
                            None
                        }
                    })
                    .unwrap_or_else(|| "shell".to_string())
            };
            let meta = read_claude_session_meta(*cpid);
            let real_cwd = meta
                .as_ref()
                .map(|m| m.cwd.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(&p.cwd);
            if !real_cwd.is_empty() {
                cwds_to_check.insert(real_cwd.to_string());
            }
            let session_id = meta.as_ref().map(|m| m.session_id.as_str()).unwrap_or("");
            let transcript = find_transcript(real_cwd, session_id);
            let mut session = read_claude_session(transcript.as_deref(), real_cwd);
            let proj = basename(real_cwd);
            let meta_name = meta.as_ref().map(|m| m.name.as_str()).unwrap_or("");
            let raw_title = if !meta_name.is_empty() {
                meta_name.to_string()
            } else if !session.title.is_empty() {
                session.title.clone()
            } else if !proj.is_empty() {
                proj
            } else {
                format!("Session {cpid}")
            };
            if let Some(m) = &meta {
                session.status = m.status;
                session.status_updated_at_ms = m.status_updated_at_ms;
                session.status_duration_secs = status_duration_secs(m.status_updated_at_ms, now_ms);
                if m.status != AgentStatus::Waiting && subagents_active(transcript.as_deref(), now_ms / 1000.0) {
                    session.status = AgentStatus::Working;
                }
                if m.status == AgentStatus::Waiting && !m.waiting_for.is_empty() {
                    session.waiting_for = m.waiting_for.clone();
                    session.latest_action = format!("WAITING: {}", m.waiting_for);
                }
            }
            let sub = subtree_map.get(cpid).cloned().unwrap_or_default();
            let running_cmd = active_running_cmd(&sub, session.status);
            let job_id = meta.as_ref().map(|m| m.job_id.clone()).unwrap_or_default();
            let agent_name = if meta_name.is_empty() { basename(real_cwd) } else { meta_name.to_string() };
            claude_map.insert(
                *cpid,
                ClaudeInfo {
                    pid: *cpid,
                    ppid: p.ppid,
                    job_id,
                    cwd: real_cwd.to_string(),
                    display_name: format!("Claude · {raw_title}"),
                    uptime: fmt_duration(p.elapsed),
                    cpu_pct: p.cpu_pct,
                    mem_mb: p.mem_mb,
                    total_cpu_pct: sub.total_cpu_pct,
                    total_mem_mb: sub.total_mem_mb,
                    cpu_hist: self.cpu_hist.get(cpid).cloned().unwrap_or_default(),
                    terminal,
                    running_cmd,
                    git: None,
                    collisions: Vec::new(),
                    session,
                    transcript,
                    live: nuke_desktop::inbox::loads_channel(&p.cmdline)
                        && nuke_desktop::inbox::dir_in(&nuke_desktop::board::hub_dir(), *cpid as u32).is_dir(),
                    agent_name,
                    agys: Vec::new(),
                    other_children: Vec::new(),
                },
            );
        }

        let mut managed_set = HashSet::new();
        let mut ide_set = HashSet::new();
        let mut cli_set = HashSet::new();
        let mut orphan_agys = Vec::new();

        for apid in &agy_pids {
            let p = &raw_map[apid];
            let chain = ancestors(*apid, &raw_map);
            let prompt = extract_agy_prompt(&p.cmdline);
            let is_hub = p.cmdline.iter().any(|a| a == "--hub");
            let owner_claude = chain.iter().copied().find(|a| claude_set.contains(a)).or_else(|| {
                // Run in the background it outlives its shell and is handed to init, but
                // it keeps the environment of the session that started it.
                let env = std::fs::read(format!("/proc/{apid}/environ")).ok().filter(|_| !is_hub)?;
                session_in_env(&env).filter(|pid| claude_set.contains(pid))
            });
            let is_ide = chain
                .iter()
                .any(|&a| a != *apid && raw_map.get(&a).is_some_and(|x| x.comm == "antigravity-ide"));

            let role = if owner_claude.is_some() {
                managed_set.insert(*apid);
                "subagent"
            } else if is_hub || is_ide {
                ide_set.insert(*apid);
                "ide-hub"
            } else {
                cli_set.insert(*apid);
                "standalone-cli"
            };

            if !p.cwd.is_empty() && role != "ide-hub" {
                cwds_to_check.insert(p.cwd.clone());
            }

            let (latest_action, last_ago, last_activity_epoch, tail_lines) = if role == "ide-hub" {
                ("Antigravity IDE hub server".to_string(), String::new(), None, Vec::new())
            } else {
                find_agy_activity(&prompt, p.start_epoch)
            };
            let sub = subtree_map.get(apid).cloned().unwrap_or_default();
            let status = infer_agy_status(last_activity_epoch, sub.total_cpu_pct, now);
            let status_duration_secs = last_activity_epoch.map(|t| (now - t).max(0.0));
            let running_cmd = active_running_cmd(&sub, status);

            let agy = AgyInfo {
                pid: *apid,
                ppid: p.ppid,
                owner_claude_pid: owner_claude,
                role: role.to_string(),
                cwd: p.cwd.clone(),
                display_name: derive_agy_name(&prompt, &p.cwd, role, *apid),
                uptime: fmt_duration(p.elapsed),
                cpu_pct: p.cpu_pct,
                mem_mb: p.mem_mb,
                total_cpu_pct: sub.total_cpu_pct,
                total_mem_mb: sub.total_mem_mb,
                cpu_hist: self.cpu_hist.get(apid).cloned().unwrap_or_default(),
                status,
                status_duration_secs,
                running_cmd,
                git: None,
                collisions: Vec::new(),
                prompt,
                cmdline: truncate_chars(&p.cmd, 500),
                latest_action,
                last_ago,
                tail_lines,
            };

            if let Some(cpid) = owner_claude {
                if let Some(c) = claude_map.get_mut(&cpid) {
                    c.agys.push(agy);
                }
            } else {
                orphan_agys.push(agy);
            }
        }

        let mut git_by_cwd: HashMap<String, Option<GitInfo>> = HashMap::new();
        for cwd in cwds_to_check {
            let info = self.get_git_info_cached(&cwd, now);
            git_by_cwd.insert(cwd, info);
        }
        self.git_cache.retain(|_, v| (now - v.checked_at) < 300.0);

        for c in claude_map.values_mut() {
            c.git = git_by_cwd.get(&c.cwd).and_then(|g| g.clone());
            for a in &mut c.agys {
                a.git = git_by_cwd.get(&a.cwd).and_then(|g| g.clone());
            }
        }
        for a in &mut orphan_agys {
            if a.role != "ide-hub" {
                a.git = git_by_cwd.get(&a.cwd).and_then(|g| g.clone());
            }
        }

        for p in raw_map.values() {
            if claude_set.contains(&p.pid) || managed_set.contains(&p.pid) || ide_set.contains(&p.pid) || cli_set.contains(&p.pid) {
                continue;
            }
            if let Some(c) = claude_map.get_mut(&p.ppid) {
                c.other_children.push(ChildProc {
                    pid: p.pid,
                    comm: p.comm.clone(),
                    label: shorten_child(p),
                });
            }
        }
        for c in claude_map.values_mut() {
            c.other_children.sort_by_key(|x| x.pid);
        }

        // A session whose `agy` subagents are busy is busy too.
        for c in claude_map.values_mut() {
            let delegating = c.agys.iter().any(|a| a.status == AgentStatus::Working);
            if delegating && c.session.status != AgentStatus::Waiting {
                c.session.status = AgentStatus::Working;
            }
        }

        let mut claudes: Vec<ClaudeInfo> = claude_pids
            .iter()
            .filter_map(|id| claude_map.remove(id))
            .collect();
        claudes.sort_by_key(|c| c.pid);

        let mut collision_inputs = Vec::new();
        for c in &claudes {
            let glabel = format!("{} (PID {})", c.display_name, c.pid);
            if let Some(g) = &c.git {
                collision_inputs.push(CollisionCandidate {
                    node_id: format!("claude-{}", c.pid),
                    group: AgentGroup::Claude(c.pid),
                    group_label: glabel.clone(),
                    toplevel: g.toplevel.clone(),
                });
            }
            for a in &c.agys {
                if let Some(g) = &a.git {
                    collision_inputs.push(CollisionCandidate {
                        node_id: format!("agy-{}", a.pid),
                        group: AgentGroup::Claude(c.pid),
                        group_label: glabel.clone(),
                        toplevel: g.toplevel.clone(),
                    });
                }
            }
        }
        for a in &orphan_agys {
            if a.role == "standalone-cli" {
                if let Some(g) = &a.git {
                    collision_inputs.push(CollisionCandidate {
                        node_id: format!("agy-{}", a.pid),
                        group: AgentGroup::StandaloneAgy(a.pid),
                        group_label: format!("{} (PID {})", a.display_name, a.pid),
                        toplevel: g.toplevel.clone(),
                    });
                }
            }
        }
        let (node_collisions, shared_folders) = compute_collisions(&collision_inputs);
        for c in &mut claudes {
            if let Some(cols) = node_collisions.get(&format!("claude-{}", c.pid)) {
                c.collisions = cols.clone();
            }
            for a in &mut c.agys {
                if let Some(cols) = node_collisions.get(&format!("agy-{}", a.pid)) {
                    a.collisions = cols.clone();
                }
            }
        }
        for a in &mut orphan_agys {
            if let Some(cols) = node_collisions.get(&format!("agy-{}", a.pid)) {
                a.collisions = cols.clone();
            }
        }

        let mut processes: Vec<ProcRow> = raw_map
            .values()
            .map(|p| {
                let tag = if claude_set.contains(&p.pid) {
                    "claude"
                } else if managed_set.contains(&p.pid) {
                    "agy-subagent"
                } else if ide_set.contains(&p.pid) {
                    "agy-ide"
                } else if cli_set.contains(&p.pid) {
                    "agy-cli"
                } else if p.cmd.to_lowercase().contains("mcp") {
                    "mcp"
                } else {
                    "system"
                };
                ProcRow {
                    pid: p.pid,
                    ppid: p.ppid,
                    comm: p.comm.clone(),
                    tag: tag.to_string(),
                    cpu_pct: p.cpu_pct,
                    mem_mb: p.mem_mb,
                    uptime: fmt_duration(p.elapsed),
                    cmd: truncate_chars(&p.cmd, 360),
                }
            })
            .collect();

        processes.sort_by(|a, b| {
            let a_ag = matches!(a.tag.as_str(), "claude" | "agy-subagent" | "agy-cli" | "agy-ide");
            let b_ag = matches!(b.tag.as_str(), "claude" | "agy-subagent" | "agy-cli" | "agy-ide");
            b_ag.cmp(&a_ag)
                .then_with(|| b.cpu_pct.partial_cmp(&a.cpu_pct).unwrap_or(std::cmp::Ordering::Equal))
                .then_with(|| b.mem_mb.partial_cmp(&a.mem_mb).unwrap_or(std::cmp::Ordering::Equal))
        });

        SystemState {
            timestamp: Local::now().format("%H:%M:%S").to_string(),
            hostname: read_hostname(),
            loadavg: read_loadavg(),
            cpu_count: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
            memory: read_memory(),
            claude_count: claude_pids.len(),
            agy_count: agy_pids.len(),
            agy_managed_count: managed_set.len(),
            agy_ide_count: ide_set.len(),
            agy_cli_count: cli_set.len(),
            total_procs: raw_map.len(),
            claudes,
            orphan_agys,
            processes,
            shared_folders,
        }
    }

    fn get_git_info_cached(&mut self, cwd: &str, now: f64) -> Option<GitInfo> {
        if let Some(cached) = self.git_cache.get(cwd) {
            if (now - cached.checked_at) < 15.0 {
                return cached.info.clone();
            }
        }
        let info = query_git_info(cwd);
        self.git_cache.insert(
            cwd.to_string(),
            CachedGit {
                checked_at: now,
                info: info.clone(),
            },
        );
        info
    }
}

fn query_git_info(cwd: &str) -> Option<GitInfo> {
    if cwd.is_empty() || !Path::new(cwd).is_dir() {
        return None;
    }
    let top_out = std::process::Command::new("git")
        .args(["--no-optional-locks", "-C", cwd, "rev-parse", "--show-toplevel"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !top_out.status.success() {
        return None;
    }
    let toplevel = String::from_utf8_lossy(&top_out.stdout).trim().to_string();
    if toplevel.is_empty() {
        return None;
    }
    let st_out = std::process::Command::new("git")
        .args(["--no-optional-locks", "-C", cwd, "status", "--porcelain=v1", "-b"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !st_out.status.success() {
        return None;
    }
    let (branch, dirty_count) = parse_git_status_porcelain(&String::from_utf8_lossy(&st_out.stdout));
    Some(GitInfo {
        toplevel,
        branch,
        dirty_count,
    })
}

pub fn parse_git_status_porcelain(output: &str) -> (String, usize) {
    let mut branch = String::new();
    let mut dirty_count = 0usize;
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("## ") {
            let b = if let Some(after) = rest.strip_prefix("No commits yet on ") {
                after
            } else if let Some(after) = rest.strip_prefix("Initial commit on ") {
                after
            } else if rest.starts_with("HEAD (no branch)") {
                "HEAD"
            } else {
                rest
            };
            let b = b.split("...").next().unwrap_or(b);
            let b = b.split(" [").next().unwrap_or(b).trim();
            branch = b.to_string();
        } else if !line.is_empty() {
            dirty_count += 1;
        }
    }
    if branch.is_empty() {
        branch = "HEAD".to_string();
    }
    (branch, dirty_count)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum AgentGroup {
    Claude(i32),
    StandaloneAgy(i32),
}

#[derive(Clone, Debug)]
struct CollisionCandidate {
    node_id: String,
    group: AgentGroup,
    group_label: String,
    toplevel: String,
}

fn compute_collisions(
    candidates: &[CollisionCandidate],
) -> (HashMap<String, Vec<String>>, Vec<SharedFolderInfo>) {
    let mut by_top: HashMap<&str, Vec<&CollisionCandidate>> = HashMap::new();
    for c in candidates {
        if !c.toplevel.is_empty() {
            by_top.entry(c.toplevel.as_str()).or_default().push(c);
        }
    }

    let mut node_collisions: HashMap<String, Vec<String>> = HashMap::new();
    let mut shared_folders: Vec<SharedFolderInfo> = Vec::new();

    let mut tops: Vec<&str> = by_top.keys().copied().collect();
    tops.sort();

    for top in tops {
        let entries = &by_top[top];
        let mut group_labels: HashMap<&AgentGroup, String> = HashMap::new();
        for e in entries {
            group_labels
                .entry(&e.group)
                .or_insert_with(|| e.group_label.clone());
        }
        if group_labels.len() < 2 {
            continue;
        }

        let mut all_names: Vec<String> = group_labels.values().cloned().collect();
        all_names.sort();
        let primary_node_id = entries
            .first()
            .map(|e| e.node_id.clone())
            .unwrap_or_default();
        shared_folders.push(SharedFolderInfo {
            toplevel: top.to_string(),
            session_names: all_names,
            primary_node_id,
        });

        for e in entries {
            let mut others: Vec<String> = group_labels
                .iter()
                .filter(|(g, _)| **g != &e.group)
                .map(|(_, lbl)| lbl.clone())
                .collect();
            others.sort();
            node_collisions
                .entry(e.node_id.clone())
                .or_default()
                .extend(others);
        }
    }

    for v in node_collisions.values_mut() {
        v.sort();
        v.dedup();
    }

    (node_collisions, shared_folders)
}

#[derive(Clone, Debug, Default)]
struct SubtreeMetrics {
    total_cpu_pct: f32,
    total_mem_mb: f32,
    running_cmd: Option<String>,
    running_cmd_cpu_pct: f32,
}

fn active_running_cmd(metrics: &SubtreeMetrics, status: AgentStatus) -> Option<String> {
    let cmd = metrics.running_cmd.as_ref()?;
    if metrics.running_cmd_cpu_pct > 0.5 || status == AgentStatus::Working {
        Some(cmd.clone())
    } else {
        None
    }
}

fn is_shell_wrapper(comm: &str) -> bool {
    matches!(
        comm,
        "sh" | "bash" | "zsh" | "fish" | "dash" | "nu" | "ksh" | "tcsh" | "csh"
    )
}

fn is_mcp_process(cmd: &str) -> bool {
    cmd.to_ascii_lowercase().contains("mcp")
}

fn format_running_cmd(cmdline: &[String], comm: &str) -> String {
    if cmdline.is_empty() {
        return comm.to_string();
    }
    let bin = basename(&cmdline[0]);
    let head = if bin.is_empty() {
        cmdline[0].as_str()
    } else {
        bin.as_str()
    };
    let full = if cmdline.len() > 1 {
        format!("{head} {}", cmdline[1..].join(" "))
    } else {
        head.to_string()
    };
    truncate_chars(&full, 80)
}

fn compute_subtree_metrics(
    root_pid: i32,
    raw_map: &HashMap<i32, RawProc>,
    children_map: &HashMap<i32, Vec<i32>>,
    agent_pids: &HashSet<i32>,
) -> SubtreeMetrics {
    let Some(root) = raw_map.get(&root_pid) else {
        return SubtreeMetrics::default();
    };
    let mut total_cpu = root.cpu_pct;
    let mut total_mem = root.mem_mb;
    let mut visited = HashSet::new();
    visited.insert(root_pid);

    // (pid, in_mcp_subtree)
    let mut stack: Vec<(i32, bool)> = children_map
        .get(&root_pid)
        .into_iter()
        .flatten()
        .map(|&cpid| (cpid, false))
        .collect();

    let mut non_agent_pids: HashSet<i32> = HashSet::new();
    let mut non_mcp_descendants: Vec<(i32, &RawProc)> = Vec::new();

    while let Some((pid, parent_mcp)) = stack.pop() {
        if !visited.insert(pid) {
            continue;
        }
        if agent_pids.contains(&pid) {
            continue;
        }
        let Some(p) = raw_map.get(&pid) else {
            continue;
        };
        total_cpu += p.cpu_pct;
        total_mem += p.mem_mb;
        non_agent_pids.insert(pid);
        let in_mcp = parent_mcp || is_mcp_process(&p.cmd);
        if !in_mcp {
            non_mcp_descendants.push((pid, p));
        }
        if let Some(kids) = children_map.get(&pid) {
            for &kid in kids {
                stack.push((kid, in_mcp));
            }
        }
    }

    let best_leaf = non_mcp_descendants
        .into_iter()
        .filter(|(pid, p)| {
            if is_shell_wrapper(&p.comm) {
                return false;
            }
            let has_non_agent_child = children_map
                .get(pid)
                .is_some_and(|kids| kids.iter().any(|k| non_agent_pids.contains(k)));
            !has_non_agent_child
        })
        .max_by(|(pid_a, a), (pid_b, b)| {
            a.cpu_pct
                .partial_cmp(&b.cpu_pct)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| pid_a.cmp(pid_b))
        })
        .map(|(_, p)| (format_running_cmd(&p.cmdline, &p.comm), p.cpu_pct));

    let (running_cmd, running_cmd_cpu_pct) = match best_leaf {
        Some((cmd, cpu)) => (Some(cmd), cpu),
        None => (None, 0.0),
    };

    SubtreeMetrics {
        total_cpu_pct: (total_cpu.min(9999.0) * 10.0).round() / 10.0,
        total_mem_mb: (total_mem * 10.0).round() / 10.0,
        running_cmd,
        running_cmd_cpu_pct,
    }
}

fn now_epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn read_uptime() -> f64 {
    fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
        .unwrap_or(0.0)
}

fn read_hostname() -> String {
    fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "localhost".to_string())
}

fn read_loadavg() -> [f32; 3] {
    let s = fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let mut it = s.split_whitespace().filter_map(|x| x.parse::<f32>().ok());
    [it.next().unwrap_or(0.0), it.next().unwrap_or(0.0), it.next().unwrap_or(0.0)]
}

fn read_memory() -> MemoryInfo {
    let text = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let mut total_kb = 0u64;
    let mut avail_kb = 0u64;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(k) = parts.next() else { continue };
        let Some(v) = parts.next().and_then(|x| x.parse::<u64>().ok()) else { continue };
        if k == "MemTotal:" {
            total_kb = v;
        } else if k == "MemAvailable:" {
            avail_kb = v;
        }
    }
    if total_kb == 0 {
        return MemoryInfo::default();
    }
    let used_kb = total_kb.saturating_sub(avail_kb);
    MemoryInfo {
        total_gb: ((total_kb as f32 / (1024.0 * 1024.0)) * 10.0).round() / 10.0,
        used_gb: ((used_kb as f32 / (1024.0 * 1024.0)) * 10.0).round() / 10.0,
        pct: ((used_kb as f32 * 100.0 / total_kb as f32) * 10.0).round() / 10.0,
    }
}

fn fmt_duration(secs: f64) -> String {
    let mut s = secs.max(0.0) as u64;
    let d = s / 86400;
    s %= 86400;
    let h = s / 3600;
    s %= 3600;
    let m = s / 60;
    s %= 60;
    if d > 0 {
        format!("{d}d {h}h {m}m")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else if m > 0 {
        format!("{m}m {s}s")
    } else {
        format!("{s}s")
    }
}

fn fmt_ago(epoch: f64) -> String {
    if epoch <= 0.0 {
        return String::new();
    }
    let diff = (now_epoch() - epoch).max(0.0) as u64;
    if diff < 5 {
        "just now".to_string()
    } else if diff < 60 {
        format!("{diff}s ago")
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86400 {
        format!("{}h ago", diff / 3600)
    } else {
        format!("{}d ago", diff / 86400)
    }
}

fn ancestors(pid: i32, map: &HashMap<i32, RawProc>) -> Vec<i32> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut cur = pid;
    while let Some(p) = map.get(&cur) {
        if !seen.insert(cur) {
            break;
        }
        out.push(cur);
        cur = p.ppid;
    }
    out
}

fn basename(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn truncate_chars(s: &str, max_len: usize) -> String {
    let count = s.chars().count();
    if count <= max_len {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_len.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The pid of the Claude session a process was started from, as `/proc/<pid>/environ` has it.
fn session_in_env(environ: &[u8]) -> Option<i32> {
    let value = environ.split(|&b| b == 0).find_map(|var| var.strip_prefix(b"CLAUDE_PID="))?;
    std::str::from_utf8(value).ok()?.parse().ok()
}

fn extract_agy_prompt(cmdline: &[String]) -> String {
    for (i, arg) in cmdline.iter().enumerate() {
        if (arg == "-p" || arg == "--prompt") && i + 1 < cmdline.len() {
            return cmdline[i + 1].trim().to_string();
        }
        if let Some(val) = arg.strip_prefix("--prompt=") {
            return val.trim().to_string();
        }
    }
    String::new()
}

fn derive_agy_name(prompt: &str, cwd: &str, role: &str, pid: i32) -> String {
    let proj = if !cwd.is_empty() && !cwd.starts_with("/tmp/") {
        basename(cwd)
    } else {
        String::new()
    };
    if role == "ide-hub" {
        return if !proj.is_empty() {
            format!("AGY IDE · {proj}")
        } else {
            "AGY IDE Hub".to_string()
        };
    }
    if role == "standalone-cli" {
        return if !proj.is_empty() {
            format!("AGY CLI · {proj}")
        } else {
            "AGY CLI".to_string()
        };
    }
    if !prompt.is_empty() {
        let mut chosen = String::new();
        for raw_ln in prompt.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let low = raw_ln.to_lowercase();
            if low.starts_with("you are one of ")
                || low.starts_with("you are an agent")
                || low.starts_with("you are a subagent")
                || low.starts_with("work only inside")
                || low.starts_with("do not touch")
                || low.starts_with("never modify")
                || low.starts_with("important:")
            {
                if let Some(idx) = raw_ln.find("Your ") {
                    let tail = raw_ln[idx..].trim();
                    if tail.len() >= 10 {
                        chosen = tail.to_string();
                        break;
                    }
                }
                continue;
            }
            chosen = raw_ln.to_string();
            break;
        }
        if chosen.is_empty() {
            chosen = prompt.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string();
        }
        let mut t = chosen.trim_start_matches('#').trim().to_string();
        for pfx in [
            "Goal:", "goal:", "Objective:", "objective:", "Brief:", "brief:",
            "Instructions:", "instructions:", "Your task:", "your task:",
            "Your job:", "your job:", "Role:", "role:", "Task:", "task:",
        ] {
            if let Some(rest) = t.strip_prefix(pfx) {
                t = rest.trim().to_string();
                break;
            }
        }
        if t.chars().count() > 42 {
            if let Some(idx) = t.find([',', '.', ';', '(']) {
                let cut = t[..idx].trim();
                if cut.chars().count() >= 8 {
                    t = cut.to_string();
                }
            }
        }
        if let Some(idx) = t.find(" in /") {
            let before = t[..idx].trim();
            if before.chars().count() >= 6 {
                t = before.to_string();
            }
        }
        let t = truncate_chars(&t, 40);
        if !t.is_empty() {
            return t;
        }
    }
    if !proj.is_empty() {
        format!("AGY · {proj}")
    } else {
        format!("AGY Subagent {pid}")
    }
}

fn shorten_child(p: &RawProc) -> String {
    if matches!(p.comm.as_str(), "zsh" | "bash" | "sh") && p.cmd.contains("-c ") {
        if p.cmd.contains("agy ") {
            return "agy shell wrapper".to_string();
        }
        return format!("{} wrapper", p.comm);
    }
    if p.cmd.to_lowercase().contains("mcp") {
        let exe = p
            .cmdline
            .first()
            .map(|s| basename(s))
            .unwrap_or_else(|| p.comm.clone());
        return format!("{exe} mcp");
    }
    truncate_chars(&p.cmd, 80)
}

fn encode_cwd_for_claude(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn read_tail_lines(path: &Path, max_bytes: u64) -> Option<(Vec<String>, f64)> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let size = meta.len();
    let mut f = File::open(path).ok()?;
    let start = size.saturating_sub(max_bytes);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let raw = String::from_utf8_lossy(&buf);
    let mut lines: Vec<String> = raw.lines().map(|l| l.to_string()).collect();
    if start > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    Some((lines, mtime))
}

#[derive(Clone, Debug, Default)]
pub struct SavedClaudeSession {
    pub session_id: String,
    pub cwd: String,
    pub project: String,
    pub title: String,
    pub last_prompt: String,
    pub ago: String,
}

pub fn list_saved_claude_sessions(limit: usize) -> Vec<SavedClaudeSession> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let projects = home.join(".claude/projects");
    let Ok(proj_entries) = fs::read_dir(&projects) else {
        return Vec::new();
    };
    let mut files: Vec<(f64, PathBuf)> = Vec::new();
    for pe in proj_entries.flatten() {
        let pdir = pe.path();
        if !pdir.is_dir() {
            continue;
        }
        if let Ok(entries) = fs::read_dir(&pdir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) == Some("jsonl") {
                    if let Ok(meta) = e.metadata() {
                        if meta.len() < 128 {
                            continue;
                        }
                        let mt = meta
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                            .map(|d| d.as_secs_f64())
                            .unwrap_or(0.0);
                        files.push((mt, p));
                    }
                }
            }
        }
    }
    files.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    files.truncate(limit);

    let mut out = Vec::new();
    for (mt, path) in files {
        let sid = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        if sid.is_empty() {
            continue;
        }
        // Read head (for cwd) and tail (for aiTitle + lastPrompt)
        let mut cwd = String::new();
        if let Ok(mut f) = File::open(&path) {
            let mut buf = vec![0u8; 8192];
            let n = f.read(&mut buf).unwrap_or(0);
            for line in String::from_utf8_lossy(&buf[..n]).lines() {
                if let Ok(obj) = serde_json::from_str::<Value>(line) {
                    if let Some(c) = obj.get("cwd").and_then(|v| v.as_str()) {
                        if !c.is_empty() {
                            cwd = c.to_string();
                            break;
                        }
                    }
                }
            }
        }
        let mut title = String::new();
        let mut last_prompt = String::new();
        if let Some((lines, _)) = read_tail_lines(&path, 262_144) {
            for line in &lines {
                let Ok(obj) = serde_json::from_str::<Value>(line) else { continue };
                match obj.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                    "ai-title" => {
                        if let Some(t) = obj.get("aiTitle").and_then(|v| v.as_str()) {
                            title = t.to_string();
                        }
                    }
                    "last-prompt" => {
                        if let Some(p) = obj.get("lastPrompt").and_then(|v| v.as_str()) {
                            last_prompt = p.to_string();
                        }
                    }
                    _ => {}
                }
            }
        }
        let project = if !cwd.is_empty() {
            basename(&cwd)
        } else {
            path.parent()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string()
        };
        let display_title = if !title.is_empty() {
            title
        } else if !last_prompt.is_empty() {
            truncate_chars(&last_prompt, 48)
        } else {
            sid.chars().take(8).collect()
        };
        out.push(SavedClaudeSession {
            session_id: sid,
            cwd,
            project,
            title: display_title,
            last_prompt: truncate_chars(&last_prompt, 120),
            ago: fmt_ago(mt),
        });
    }
    out
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ClaudeSessionMeta {
    session_id: String,
    job_id: String,
    cwd: String,
    name: String,
    status: AgentStatus,
    status_updated_at_ms: Option<f64>,
    waiting_for: String,
    is_spare: bool,
}

pub fn parse_claude_status(s: &str) -> AgentStatus {
    match s.trim().to_ascii_lowercase().as_str() {
        // `shell`: the reply is done but a background command is still running.
        "busy" | "working" | "shell" => AgentStatus::Working,
        "waiting" => AgentStatus::Waiting,
        "idle" => AgentStatus::Idle,
        _ => AgentStatus::Unknown,
    }
}

pub fn parse_status_updated_at_ms(val: Option<&Value>, now_ms: f64) -> Option<f64> {
    let raw_num = val.and_then(|v| {
        v.as_f64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
    })?;
    if !raw_num.is_finite() || raw_num <= 0.0 {
        return None;
    }
    // Defensive guard if seconds were written instead of milliseconds
    let ms = if now_ms >= 1e12 && (1e9..1e10).contains(&raw_num) {
        raw_num * 1000.0
    } else {
        raw_num
    };
    Some(ms)
}

pub fn status_duration_secs(updated_ms: Option<f64>, now_ms: f64) -> Option<f64> {
    let ts = updated_ms?;
    if !ts.is_finite() || !now_ms.is_finite() {
        return None;
    }
    Some(((now_ms - ts).max(0.0)) / 1000.0)
}

/// True if a subagent of this session wrote to its transcript in the last two minutes.
fn subagents_active(transcript: Option<&Path>, now_epoch: f64) -> bool {
    let Some(dir) = transcript.map(|t| t.with_extension("").join("subagents")) else { return false };
    let Ok(entries) = fs::read_dir(dir) else { return false };
    entries.flatten().filter_map(|e| e.metadata().ok()?.modified().ok()).any(|at| {
        at.duration_since(std::time::UNIX_EPOCH).is_ok_and(|t| now_epoch - t.as_secs_f64() < 120.0)
    })
}

pub fn infer_agy_status(last_activity_epoch: Option<f64>, total_cpu_pct: f32, now_epoch: f64) -> AgentStatus {
    let recent = last_activity_epoch.is_some_and(|t| t > 0.0 && (now_epoch - t) < 120.0);
    if recent || total_cpu_pct > 1.0 {
        AgentStatus::Working
    } else {
        AgentStatus::Idle
    }
}

fn parse_claude_session_meta_str(raw: &str, now_ms: f64) -> Option<ClaudeSessionMeta> {
    let obj = serde_json::from_str::<Value>(raw).ok()?;
    let status = obj
        .get("status")
        .and_then(|v| v.as_str())
        .map(parse_claude_status)
        .unwrap_or(AgentStatus::Unknown);
    let waiting_for = if status == AgentStatus::Waiting {
        obj.get("waitingFor")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    } else {
        String::new()
    };
    Some(ClaudeSessionMeta {
        session_id: obj.get("sessionId").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        job_id: obj.get("jobId").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        cwd: obj.get("cwd").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        name: obj.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        status,
        status_updated_at_ms: parse_status_updated_at_ms(obj.get("statusUpdatedAt"), now_ms),
        waiting_for,
        is_spare: obj.get("spare").and_then(|v| v.as_bool()).unwrap_or(false),
    })
}

fn read_claude_session_meta(pid: i32) -> Option<ClaudeSessionMeta> {
    let home = dirs::home_dir()?;
    let path = home.join(".claude/sessions").join(format!("{pid}.json"));
    let raw = fs::read_to_string(path).ok()?;
    parse_claude_session_meta_str(&raw, now_epoch() * 1000.0)
}

fn find_transcript(cwd: &str, session_id: &str) -> Option<PathBuf> {
    if session_id.is_empty() {
        return None;
    }
    let projects = dirs::home_dir()?.join(".claude/projects");
    let name = format!("{session_id}.jsonl");
    let direct = projects.join(encode_cwd_for_claude(cwd)).join(&name);
    if direct.is_file() {
        return Some(direct);
    }
    // Worktree fallback: Claude updates `cwd` in sessions/<pid>.json when entering a worktree,
    // but keeps writing the .jsonl file under the original project directory.
    fs::read_dir(projects)
        .ok()?
        .flatten()
        .find_map(|e| Some(e.path().join(&name)).filter(|c| c.is_file()))
}

/// The summary shown on nodes and in the Inspector; falls back to the newest file in the
/// project folder when the session id is unknown.
fn read_claude_session(exact: Option<&Path>, cwd: &str) -> ClaudeSession {
    let Some(home) = dirs::home_dir() else {
        return ClaudeSession::default();
    };
    let proj_dir = home.join(".claude/projects").join(encode_cwd_for_claude(cwd));
    let path_owned = if let Some(p) = exact {
        p.to_path_buf()
    } else {
        let mut candidates: Vec<(SystemTime, PathBuf)> = Vec::new();
        if let Ok(entries) = fs::read_dir(&proj_dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) == Some("jsonl") {
                    if let Ok(meta) = e.metadata() {
                        if let Ok(mt) = meta.modified() {
                            candidates.push((mt, p));
                        }
                    }
                }
            }
        }
        candidates.sort_by(|a, b| b.0.cmp(&a.0));
        let Some((_, p)) = candidates.into_iter().next() else {
            return ClaudeSession::default();
        };
        p
    };
    let path = &path_owned;
    let Some((lines, mtime)) = read_tail_lines(path, 524_288) else {
        return ClaudeSession::default();
    };
    parse_claude_transcript_lines(&lines, mtime)
}

pub fn parse_claude_transcript_lines(lines: &[String], mtime: f64) -> ClaudeSession {
    let mut title = String::new();
    let mut last_prompt = String::new();
    let mut last_ts = String::new();
    let mut actions = Vec::new();
    let mut last_model = String::new();
    let mut last_usage: Option<TokenUsage> = None;

    for line in lines {
        let Ok(obj) = serde_json::from_str::<Value>(line) else { continue };
        let etype = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let ts = obj.get("timestamp").and_then(|v| v.as_str()).unwrap_or("");
        let is_sidechain = obj.get("isSidechain").and_then(|v| v.as_bool()).unwrap_or(false);
        // A subagent's lines are not the session's.
        if is_sidechain {
            continue;
        }
        if etype == "ai-title" {
            if let Some(t) = obj.get("aiTitle").and_then(|v| v.as_str()) {
                title = t.to_string();
            }
        } else if etype == "last-prompt" {
            if let Some(p) = obj.get("lastPrompt").and_then(|v| v.as_str()) {
                last_prompt = p.to_string();
            }
        } else if etype == "assistant" {
            {
                if let Some(msg) = obj.get("message") {
                    if let Some(m) = msg.get("model").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                        last_model = m.to_string();
                    }
                    if let Some(u) = msg.get("usage").and_then(|v| v.as_object()) {
                        let has_any = ["input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens", "output_tokens"]
                            .iter()
                            .any(|k| u.contains_key(*k));
                        if has_any {
                            let model = msg
                                .get("model")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.is_empty())
                                .map(|s| s.to_string())
                                .unwrap_or_else(|| last_model.clone());
                            last_usage = Some(TokenUsage {
                                model,
                                input_tokens: u.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                                cache_read_input_tokens: u
                                    .get("cache_read_input_tokens")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(0),
                                cache_creation_input_tokens: u
                                    .get("cache_creation_input_tokens")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(0),
                                output_tokens: u.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                            });
                        }
                    }
                }
            }
            if let Some(content) = obj.get("message").and_then(|m| m.get("content")).and_then(|c| c.as_array()) {
                for item in content {
                    let ct = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    if ct == "tool_use" {
                        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("Tool");
                        let detail = summarize_input(item.get("input"));
                        actions.push(ActionItem {
                            name: name.to_string(),
                            text: if detail.is_empty() { name.to_string() } else { detail },
                        });
                        if !ts.is_empty() {
                            last_ts = ts.to_string();
                        }
                    } else if ct == "text" {
                        if let Some(txt) = item.get("text").and_then(|v| v.as_str()) {
                            let one = txt.split_whitespace().collect::<Vec<_>>().join(" ");
                            if !one.is_empty() {
                                actions.push(ActionItem {
                                    name: "Reply".to_string(),
                                    text: truncate_chars(&one, 180),
                                });
                                if !ts.is_empty() {
                                    last_ts = ts.to_string();
                                }
                            }
                        }
                    }
                }
            }
        } else if etype == "user" {
            if let Some(txt) = obj.get("message").and_then(|m| m.get("content")).and_then(|c| c.as_str()) {
                if !txt.trim().is_empty() {
                    last_prompt = txt.trim().to_string();
                    actions.push(ActionItem {
                        name: "User".to_string(),
                        text: truncate_chars(txt.trim(), 180),
                    });
                    if !ts.is_empty() {
                        last_ts = ts.to_string();
                    }
                }
            }
        }
    }

    let mut tail_lines: Vec<String> = actions
        .iter()
        .rev()
        .take(25)
        .map(|a| format!("[{}] {}", a.name, truncate_chars(&a.text, 120)))
        .collect();
    tail_lines.reverse();

    actions.reverse();
    actions.truncate(8);
    let latest_action = actions
        .first()
        .map(|a| format!("{}: {}", a.name, a.text))
        .unwrap_or_else(|| "Idle".to_string());
    let last_epoch = DateTime::parse_from_rfc3339(&last_ts)
        .map(|dt| dt.with_timezone(&Utc).timestamp() as f64)
        .unwrap_or(mtime);

    ClaudeSession {
        title,
        last_prompt: truncate_chars(&last_prompt, 500),
        latest_action: truncate_chars(&latest_action, 240),
        last_ago: fmt_ago(last_epoch),
        recent_actions: actions,
        status: AgentStatus::Unknown,
        status_updated_at_ms: None,
        status_duration_secs: None,
        waiting_for: String::new(),
        usage: last_usage,
        tail_lines,
    }
}

fn summarize_input(inp: Option<&Value>) -> String {
    let Some(map) = inp.and_then(|v| v.as_object()) else {
        return String::new();
    };
    for key in ["command", "file_path", "path", "pattern", "query", "url", "description", "prompt"] {
        if let Some(s) = map.get(key).and_then(|v| v.as_str()) {
            let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
            if !one.is_empty() {
                return truncate_chars(&one, 140);
            }
        }
    }
    String::new()
}

fn find_agy_activity(prompt: &str, start_epoch: f64) -> (String, String, Option<f64>, Vec<String>) {
    let Some(home) = dirs::home_dir() else {
        return (String::new(), String::new(), None, Vec::new());
    };
    let brain = home.join(".gemini/antigravity-cli/brain");
    let Ok(entries) = fs::read_dir(&brain) else {
        return (String::new(), String::new(), None, Vec::new());
    };
    let mut dirs_vec: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.is_dir() {
                Some((e.metadata().ok()?.modified().ok()?, p))
            } else {
                None
            }
        })
        .collect();
    dirs_vec.sort_by(|a, b| b.0.cmp(&a.0));
    dirs_vec.truncate(15);

    let head_probe = prompt
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let probe40: String = head_probe.chars().take(40).collect();

    let mut best: Option<(f64, PathBuf)> = None;
    for (_, d) in dirs_vec {
        let tr = d.join(".system_generated/logs/transcript.jsonl");
        if !tr.is_file() {
            continue;
        }
        let Ok(meta) = fs::metadata(&tr) else { continue };
        let mt = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|x| x.as_secs_f64())
            .unwrap_or(0.0);
        if mt < start_epoch - 120.0 {
            continue;
        }
        let mut f = match File::open(&tr) {
            Ok(f) => f,
            Err(_) => continue,
        };
        let mut buf = vec![0u8; 4096];
        let n = f.read(&mut buf).unwrap_or(0);
        let head = String::from_utf8_lossy(&buf[..n]).to_lowercase();
        let mut score = 0.0;
        if !probe40.is_empty() && head.contains(&probe40) {
            score += 100.0;
        } else if head_probe
            .split_whitespace()
            .filter(|w| w.len() > 5)
            .take(5)
            .any(|w| head.contains(w))
        {
            score += 20.0;
        }
        if (mt - start_epoch).abs() < 1800.0 {
            score += 5.0;
        }
        if score >= 20.0 && best.as_ref().is_none_or(|(bs, _)| score > *bs) {
            best = Some((score, tr));
        }
    }

    let Some((_, tr_path)) = best else {
        return ("Running…".to_string(), String::new(), None, Vec::new());
    };
    let Some((lines, mt)) = read_tail_lines(&tr_path, 262_144) else {
        return ("Running…".to_string(), String::new(), None, Vec::new());
    };

    let mut latest = String::new();
    let mut tail_lines = Vec::new();
    for line in &lines {
        let Ok(obj) = serde_json::from_str::<Value>(line) else { continue };
        if let Some(tcs) = obj.get("tool_calls").and_then(|v| v.as_array()) {
            for tc in tcs {
                let name = tc
                    .get("name")
                    .or_else(|| tc.get("function").and_then(|f| f.get("name")))
                    .and_then(|v| v.as_str())
                    .unwrap_or("Tool");
                let detail = summarize_input(tc.get("args").or_else(|| tc.get("arguments")));
                let msg = if detail.is_empty() {
                    name.to_string()
                } else {
                    format!("{name}: {detail}")
                };
                tail_lines.push(format!("[tool] {}", truncate_chars(&msg, 120)));
                latest = msg;
            }
        }
        let role = obj
            .get("role")
            .or_else(|| obj.get("type"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if matches!(role, "assistant" | "model") {
            if let Some(s) = obj.get("content").and_then(|v| v.as_str()) {
                let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
                if !one.is_empty() {
                    let msg = format!("Reply: {}", truncate_chars(&one, 160));
                    tail_lines.push(format!("[reply] {}", truncate_chars(&one, 120)));
                    latest = msg;
                }
            }
        }
    }
    if tail_lines.len() > 25 {
        let drop_n = tail_lines.len() - 25;
        tail_lines.drain(0..drop_n);
    }
    if latest.is_empty() {
        latest = "Working…".to_string();
    }
    (latest, fmt_ago(mt), Some(mt), tail_lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_raw(pid: i32, ppid: i32, comm: &str, cmdline: &[&str], cpu_pct: f32, mem_mb: f32) -> RawProc {
        let cmdline_v: Vec<String> = cmdline.iter().map(|s| s.to_string()).collect();
        let cmd = if cmdline_v.is_empty() {
            format!("[{comm}]")
        } else {
            cmdline_v.join(" ")
        };
        RawProc {
            pid,
            ppid,
            comm: comm.to_string(),
            cmdline: cmdline_v,
            cmd,
            cwd: String::new(),
            elapsed: 10.0,
            start_epoch: 1000.0,
            cpu_pct,
            mem_mb,
        }
    }

    #[test]
    fn claude_session_meta_parses_status_and_handles_timestamps_defensively() {
        let now_ms = 1_780_000_120_000.0;
        let raw = r#"{
            "sessionId": "abc-123",
            "cwd": "/tmp/repo",
            "name": "bugfixes",
            "status": "waiting",
            "statusUpdatedAt": 1780000000000,
            "waitingFor": "permission to run cargo test"
        }"#;
        let meta = parse_claude_session_meta_str(raw, now_ms).unwrap();
        assert_eq!(meta.status, AgentStatus::Waiting);
        assert_eq!(meta.waiting_for, "permission to run cargo test");
        assert_eq!(status_duration_secs(meta.status_updated_at_ms, now_ms), Some(120.0));

        // Busy clears waitingFor even if stale in file
        let busy_raw = r#"{"status": "busy", "statusUpdatedAt": "1780000100000", "waitingFor": "stale"}"#;
        let busy = parse_claude_session_meta_str(busy_raw, now_ms).unwrap();
        assert_eq!(busy.status, AgentStatus::Working);
        assert_eq!(busy.waiting_for, "");
        assert_eq!(status_duration_secs(busy.status_updated_at_ms, now_ms), Some(20.0));

        // Future timestamp clamps to 0s instead of negative
        let future_raw = r#"{"status": "idle", "statusUpdatedAt": 1780000999000}"#;
        let future = parse_claude_session_meta_str(future_raw, now_ms).unwrap();
        assert_eq!(future.status, AgentStatus::Idle);
        assert_eq!(status_duration_secs(future.status_updated_at_ms, now_ms), Some(0.0));

        // Missing/bad timestamp & unknown status
        let bad_raw = r#"{"status": "starting", "statusUpdatedAt": -5}"#;
        let bad = parse_claude_session_meta_str(bad_raw, now_ms).unwrap();
        assert_eq!(bad.status, AgentStatus::Unknown);
        assert_eq!(bad.status_updated_at_ms, None);
        assert_eq!(status_duration_secs(bad.status_updated_at_ms, now_ms), None);

        let null_ts = r#"{"status": "idle", "statusUpdatedAt": null}"#;
        let n = parse_claude_session_meta_str(null_ts, now_ms).unwrap();
        assert_eq!(n.status_updated_at_ms, None);
    }

    #[test]
    fn a_detached_process_still_names_its_session() {
        assert_eq!(session_in_env(b"HOME=/h\0CLAUDE_PID=2882615\0X=1\0"), Some(2882615));
        assert_eq!(session_in_env(b"HOME=/h\0OLD_CLAUDE_PID=5\0"), None);
        assert_eq!(session_in_env(b"CLAUDE_PID=\0"), None);
    }

    #[test]
    fn infer_agy_status_uses_transcript_recency_or_cpu_never_waiting() {
        let now = 10_000.0;
        assert_eq!(infer_agy_status(Some(9_950.0), 0.1, now), AgentStatus::Working);
        assert_eq!(infer_agy_status(Some(9_800.0), 2.5, now), AgentStatus::Working);
        assert_eq!(infer_agy_status(Some(9_800.0), 1.0, now), AgentStatus::Idle);
        assert_eq!(infer_agy_status(None, 0.4, now), AgentStatus::Idle);
        assert_eq!(infer_agy_status(None, 5.0, now), AgentStatus::Working);
    }

    #[test]
    fn parse_git_status_porcelain_handles_branches_and_dirty_count() {
        let out = "## main...origin/main [ahead 1]\n M src/app.rs\n?? notes.txt\nA  Cargo.lock\n";
        assert_eq!(parse_git_status_porcelain(out), ("main".to_string(), 3));

        let clean = "## feat/cool-thing...origin/feat/cool-thing\n";
        assert_eq!(parse_git_status_porcelain(clean), ("feat/cool-thing".to_string(), 0));

        let init = "## No commits yet on main\n?? README.md\n";
        assert_eq!(parse_git_status_porcelain(init), ("main".to_string(), 1));

        let detached = "## HEAD (no branch)\n M a.txt\n";
        assert_eq!(parse_git_status_porcelain(detached), ("HEAD".to_string(), 1));
    }

    #[test]
    fn collision_detection_groups_claude_with_subagents_and_flags_independent_groups() {
        // Same Claude + its own subagent in same repo -> NO collision
        let same_group = vec![
            CollisionCandidate {
                node_id: "claude-1".into(),
                group: AgentGroup::Claude(1),
                group_label: "Claude · a (PID 1)".into(),
                toplevel: "/repo/x".into(),
            },
            CollisionCandidate {
                node_id: "agy-2".into(),
                group: AgentGroup::Claude(1),
                group_label: "Claude · a (PID 1)".into(),
                toplevel: "/repo/x".into(),
            },
        ];
        let (cols, shared) = compute_collisions(&same_group);
        assert!(cols.is_empty());
        assert!(shared.is_empty());

        // Two independent groups (Claude 1 + subagent 2 vs orphan AGY 3) -> collision!
        let two_groups = vec![
            CollisionCandidate {
                node_id: "claude-1".into(),
                group: AgentGroup::Claude(1),
                group_label: "Claude · a (PID 1)".into(),
                toplevel: "/repo/x".into(),
            },
            CollisionCandidate {
                node_id: "agy-2".into(),
                group: AgentGroup::Claude(1),
                group_label: "Claude · a (PID 1)".into(),
                toplevel: "/repo/x".into(),
            },
            CollisionCandidate {
                node_id: "agy-3".into(),
                group: AgentGroup::StandaloneAgy(3),
                group_label: "AGY CLI · x (PID 3)".into(),
                toplevel: "/repo/x".into(),
            },
        ];
        let (cols2, shared2) = compute_collisions(&two_groups);
        assert_eq!(shared2.len(), 1);
        assert_eq!(shared2[0].toplevel, "/repo/x");
        assert_eq!(cols2["claude-1"], vec!["AGY CLI · x (PID 3)".to_string()]);
        assert_eq!(cols2["agy-2"], vec!["AGY CLI · x (PID 3)".to_string()]);
        assert_eq!(cols2["agy-3"], vec!["Claude · a (PID 1)".to_string()]);
    }

    #[test]
    fn parse_claude_transcript_lines_extracts_last_non_sidechain_usage() {
        let lines = vec![
            r#"{"type":"assistant","message":{"model":"claude-sonnet-4-5","usage":{"input_tokens":100,"cache_read_input_tokens":2000,"cache_creation_input_tokens":300,"output_tokens":50},"content":[{"type":"text","text":"hi"}]}}"#.to_string(),
            r#"{"type":"assistant","isSidechain":true,"message":{"model":"claude-haiku-4-5","usage":{"input_tokens":99999,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":10},"content":[{"type":"text","text":"side"}]}}"#.to_string(),
            r#"{"type":"assistant","message":{"model":"claude-opus-4-6","usage":{"input_tokens":1200,"cache_read_input_tokens":135000,"cache_creation_input_tokens":6150,"output_tokens":840},"content":[{"type":"text","text":"done"}]}}"#.to_string(),
            r#"{"type":"assistant","message":{"model":"claude-opus-4-6","content":[{"type":"tool_use","name":"Bash","input":{"command":"cargo test"}}]}}"#.to_string(),
        ];
        let session = parse_claude_transcript_lines(&lines, 1000.0);
        let usage = session.usage.expect("usage should be present");
        assert_eq!(usage.model, "claude-opus-4-6");
        assert_eq!(usage.input_tokens, 1200);
        assert_eq!(usage.cache_read_input_tokens, 135_000);
        assert_eq!(usage.cache_creation_input_tokens, 6_150);
        assert_eq!(usage.output_tokens, 840);
        assert_eq!(usage.context_tokens(), 142_350);
    }

    #[test]
    fn subtree_metrics_excludes_descendant_agents_and_picks_meaningful_running_leaf() {
        let mut raw_map = HashMap::new();
        // Claude (10) -> bash (11) -> cargo test (12)
        // Claude (10) -> mcp-server (13) -> node helper (14)
        // Claude (10) -> AGY subagent (20) -> cargo build (21)
        raw_map.insert(10, mk_raw(10, 1, "claude", &["claude"], 2.0, 100.0));
        raw_map.insert(11, mk_raw(11, 10, "bash", &["bash", "-c", "cargo test"], 0.1, 5.0));
        raw_map.insert(12, mk_raw(12, 11, "cargo", &["/home/u/.cargo/bin/cargo", "test"], 45.0, 200.0));
        raw_map.insert(13, mk_raw(13, 10, "node", &["node", "/opt/mcp-server/index.js"], 1.0, 50.0));
        raw_map.insert(14, mk_raw(14, 13, "python3", &["python3", "helper.py"], 80.0, 40.0));
        raw_map.insert(20, mk_raw(20, 10, "agy", &["agy", "-p", "sub"], 3.0, 90.0));
        raw_map.insert(21, mk_raw(21, 20, "cargo", &["/usr/bin/cargo", "build"], 90.0, 300.0));

        let mut children_map: HashMap<i32, Vec<i32>> = HashMap::new();
        for p in raw_map.values() {
            children_map.entry(p.ppid).or_default().push(p.pid);
        }
        let agent_pids: HashSet<i32> = [10, 20].into_iter().collect();

        let m_claude = compute_subtree_metrics(10, &raw_map, &children_map, &agent_pids);
        // Includes 10, 11, 12, 13, 14; excludes 20 and 21
        assert!((m_claude.total_cpu_pct - 128.1).abs() < 0.05);
        assert!((m_claude.total_mem_mb - 395.0).abs() < 0.05);
        // Skips MCP subtree (13, 14) and shell wrapper (11), picks cargo test (12)
        assert_eq!(m_claude.running_cmd.as_deref(), Some("cargo test"));

        let m_agy = compute_subtree_metrics(20, &raw_map, &children_map, &agent_pids);
        assert!((m_agy.total_cpu_pct - 93.0).abs() < 0.05);
        assert!((m_agy.total_mem_mb - 390.0).abs() < 0.05);
        assert_eq!(m_agy.running_cmd.as_deref(), Some("cargo build"));
    }

    #[test]
    fn active_running_cmd_requires_active_cpu_or_working_status() {
        let mut raw_map = HashMap::new();
        raw_map.insert(10, mk_raw(10, 1, "claude", &["claude"], 0.0, 100.0));
        raw_map.insert(11, mk_raw(11, 10, "sleep", &["sleep", "60"], 0.0, 2.0));
        let mut children_map: HashMap<i32, Vec<i32>> = HashMap::new();
        children_map.insert(10, vec![11]);
        let agent_pids: HashSet<i32> = [10].into_iter().collect();

        let idle_sleep = compute_subtree_metrics(10, &raw_map, &children_map, &agent_pids);
        assert_eq!(idle_sleep.running_cmd.as_deref(), Some("sleep 60"));
        // 0% CPU leaf: hidden for Idle/Waiting/Unknown, shown only when Working (I/O-blocked build)
        assert_eq!(active_running_cmd(&idle_sleep, AgentStatus::Idle), None);
        assert_eq!(active_running_cmd(&idle_sleep, AgentStatus::Waiting), None);
        assert_eq!(active_running_cmd(&idle_sleep, AgentStatus::Unknown), None);
        assert_eq!(
            active_running_cmd(&idle_sleep, AgentStatus::Working).as_deref(),
            Some("sleep 60")
        );

        // Threshold boundary: 0.5% is not > 0.5%, 0.6% is active even when Idle
        let at_threshold = SubtreeMetrics {
            total_cpu_pct: 0.5,
            total_mem_mb: 10.0,
            running_cmd: Some("tail -f log".into()),
            running_cmd_cpu_pct: 0.5,
        };
        assert_eq!(active_running_cmd(&at_threshold, AgentStatus::Idle), None);

        let above_threshold = SubtreeMetrics {
            running_cmd_cpu_pct: 0.6,
            ..at_threshold
        };
        assert_eq!(
            active_running_cmd(&above_threshold, AgentStatus::Idle).as_deref(),
            Some("tail -f log")
        );

        let no_cmd = SubtreeMetrics::default();
        assert_eq!(active_running_cmd(&no_cmd, AgentStatus::Working), None);
    }

    #[test]
    fn background_jobs_and_fresh_subagents_count_as_working() {
        assert_eq!(parse_claude_status("shell"), AgentStatus::Working);
        let dir = std::env::temp_dir().join(nuke_desktop::board::new_id("nuke-sub"));
        fs::create_dir_all(dir.join("s/subagents")).unwrap();
        let transcript = dir.join("s.jsonl");
        assert!(!subagents_active(Some(&transcript), now_epoch()));
        fs::write(dir.join("s/subagents/agent-1.jsonl"), "{}").unwrap();
        assert!(subagents_active(Some(&transcript), now_epoch()));
        assert!(!subagents_active(Some(&transcript), now_epoch() + 600.0));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn subagent_lines_do_not_speak_for_the_session() {
        let lines = [
            r#"{"type":"user","message":{"content":"mine"}}"#.to_string(),
            r#"{"type":"user","isSidechain":true,"message":{"content":"subagent prompt"}}"#.to_string(),
            r#"{"type":"assistant","isSidechain":true,"message":{"content":[{"type":"text","text":"subagent reply"}]}}"#.to_string(),
        ];
        let session = parse_claude_transcript_lines(&lines, 0.0);
        assert_eq!(session.last_prompt, "mine");
        assert_eq!(session.latest_action, "User: mine");
    }
}

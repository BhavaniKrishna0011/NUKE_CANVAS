use chrono::{DateTime, Local, Utc};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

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
    pub cpu_hist: Vec<f32>,
    pub prompt: String,
    pub cmdline: String,
    pub latest_action: String,
    pub last_ago: String,
}

#[derive(Clone, Debug, Default)]
pub struct ClaudeInfo {
    pub pid: i32,
    pub ppid: i32,
    pub cwd: String,
    pub display_name: String,
    pub uptime: String,
    pub cpu_pct: f32,
    pub mem_mb: f32,
    pub cpu_hist: Vec<f32>,
    pub terminal: String,
    pub session: ClaudeSession,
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

pub struct ProcScanner {
    prev_ticks: HashMap<i32, (u64, f64)>,
    cpu_hist: HashMap<i32, Vec<f32>>,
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
        for p in raw_map.values() {
            if matches!(p.comm.as_str(), "claude" | "agy")
                || (p.comm == "claude.exe" && p.cmd.contains("bg-spare") && !p.cmd.contains("bg-pty-host"))
            {
                let hist = self.cpu_hist.entry(p.pid).or_default();
                hist.push(p.cpu_pct);
                if hist.len() > 20 {
                    let drop_n = hist.len() - 20;
                    hist.drain(0..drop_n);
                }
            }
        }
        self.cpu_hist.retain(|pid, _| alive.contains(pid));

        let mut claude_pids: Vec<i32> = raw_map
            .values()
            .filter(|p| {
                if p.comm == "claude" {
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

        let mut claude_map: HashMap<i32, ClaudeInfo> = HashMap::new();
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
            let session_id = meta.as_ref().map(|m| m.session_id.as_str()).unwrap_or("");
            let session = read_claude_session(*cpid, real_cwd, session_id);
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
            let mut session = session;
            if let Some(m) = &meta {
                if m.status == "waiting" && !m.waiting_for.is_empty() {
                    session.latest_action = format!("WAITING: {}", m.waiting_for);
                }
            }
            claude_map.insert(
                *cpid,
                ClaudeInfo {
                    pid: *cpid,
                    ppid: p.ppid,
                    cwd: real_cwd.to_string(),
                    display_name: format!("Claude · {raw_title}"),
                    uptime: fmt_duration(p.elapsed),
                    cpu_pct: p.cpu_pct,
                    mem_mb: p.mem_mb,
                    cpu_hist: self.cpu_hist.get(cpid).cloned().unwrap_or_default(),
                    terminal,
                    session,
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
            let owner_claude = chain.iter().copied().find(|a| claude_set.contains(a));
            let prompt = extract_agy_prompt(&p.cmdline);
            let is_hub = p.cmdline.iter().any(|a| a == "--hub");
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

            let (latest_action, last_ago) = if role == "ide-hub" {
                ("Antigravity IDE hub server".to_string(), String::new())
            } else {
                find_agy_activity(&prompt, p.start_epoch)
            };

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
                cpu_hist: self.cpu_hist.get(apid).cloned().unwrap_or_default(),
                prompt,
                cmdline: truncate_chars(&p.cmd, 500),
                latest_action,
                last_ago,
            };

            if let Some(cpid) = owner_claude {
                if let Some(c) = claude_map.get_mut(&cpid) {
                    c.agys.push(agy);
                }
            } else {
                orphan_agys.push(agy);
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

        let mut claudes: Vec<ClaudeInfo> = claude_pids
            .iter()
            .filter_map(|id| claude_map.remove(id))
            .collect();
        claudes.sort_by_key(|c| c.pid);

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
        }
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
    if let Some(first) = prompt.lines().map(str::trim).find(|l| !l.is_empty()) {
        let mut t = first.trim_start_matches('#').trim().to_string();
        for pfx in ["Goal:", "goal:", "Objective:", "objective:", "Brief:", "brief:", "Instructions:", "instructions:"] {
            if let Some(rest) = t.strip_prefix(pfx) {
                t = rest.trim().to_string();
                break;
            }
        }
        if t.chars().count() > 42 {
            if let Some(idx) = t.find([',', '.', ';', '(']) {
                let cut = t[..idx].trim();
                if cut.chars().count() >= 10 {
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

struct ClaudeSessionMeta {
    session_id: String,
    cwd: String,
    name: String,
    status: String,
    waiting_for: String,
    is_spare: bool,
}

fn read_claude_session_meta(pid: i32) -> Option<ClaudeSessionMeta> {
    let home = dirs::home_dir()?;
    let path = home.join(".claude/sessions").join(format!("{pid}.json"));
    let raw = fs::read_to_string(path).ok()?;
    let obj = serde_json::from_str::<Value>(&raw).ok()?;
    Some(ClaudeSessionMeta {
        session_id: obj.get("sessionId").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        cwd: obj.get("cwd").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        name: obj.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        status: obj.get("status").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        waiting_for: obj.get("waitingFor").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        is_spare: obj.get("spare").and_then(|v| v.as_bool()).unwrap_or(false),
    })
}

fn read_claude_session(_pid: i32, cwd: &str, session_id: &str) -> ClaudeSession {
    let Some(home) = dirs::home_dir() else {
        return ClaudeSession::default();
    };
    let proj_dir = home.join(".claude/projects").join(encode_cwd_for_claude(cwd));
    let exact_path = if !session_id.is_empty() {
        let p = proj_dir.join(format!("{session_id}.jsonl"));
        if p.is_file() { Some(p) } else { None }
    } else {
        None
    };
    let path_owned = if let Some(p) = exact_path {
        p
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

    let mut title = String::new();
    let mut last_prompt = String::new();
    let mut last_ts = String::new();
    let mut actions = Vec::new();

    for line in &lines {
        let Ok(obj) = serde_json::from_str::<Value>(line) else { continue };
        let etype = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let ts = obj.get("timestamp").and_then(|v| v.as_str()).unwrap_or("");
        if etype == "ai-title" {
            if let Some(t) = obj.get("aiTitle").and_then(|v| v.as_str()) {
                title = t.to_string();
            }
        } else if etype == "last-prompt" {
            if let Some(p) = obj.get("lastPrompt").and_then(|v| v.as_str()) {
                last_prompt = p.to_string();
            }
        } else if etype == "assistant" {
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

fn find_agy_activity(prompt: &str, start_epoch: f64) -> (String, String) {
    let Some(home) = dirs::home_dir() else {
        return (String::new(), String::new());
    };
    let brain = home.join(".gemini/antigravity-cli/brain");
    let Ok(entries) = fs::read_dir(&brain) else {
        return (String::new(), String::new());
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
        return ("Running…".to_string(), String::new());
    };
    let Some((lines, mt)) = read_tail_lines(&tr_path, 262_144) else {
        return ("Running…".to_string(), String::new());
    };

    let mut latest = String::new();
    for line in lines.iter().rev() {
        let Ok(obj) = serde_json::from_str::<Value>(line) else { continue };
        if let Some(tcs) = obj.get("tool_calls").and_then(|v| v.as_array()) {
            if let Some(tc) = tcs.first() {
                let name = tc
                    .get("name")
                    .or_else(|| tc.get("function").and_then(|f| f.get("name")))
                    .and_then(|v| v.as_str())
                    .unwrap_or("Tool");
                let detail = summarize_input(tc.get("args").or_else(|| tc.get("arguments")));
                latest = if detail.is_empty() {
                    name.to_string()
                } else {
                    format!("{name}: {detail}")
                };
                break;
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
                    latest = format!("Reply: {}", truncate_chars(&one, 160));
                    break;
                }
            }
        }
    }
    if latest.is_empty() {
        latest = "Working…".to_string();
    }
    (latest, fmt_ago(mt))
}

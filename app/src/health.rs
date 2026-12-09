//! A project's health beyond git: dev servers and containers running from it, its pull requests and CI on
//! GitHub, and its size on disk.
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;

#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub port: u16,
    pub name: String, // the program listening, e.g. node
}

/// Listening TCP ports as (port, pid), from `ss` on Linux and `netstat` on Windows.
fn listening() -> Vec<(u16, u32)> {
    if cfg!(windows) {
        let Some(o) = crate::platform::bg("netstat").args(["-ano", "-p", "TCP"]).stdin(Stdio::null()).output().ok() else { return vec![] };
        return parse_netstat(&String::from_utf8_lossy(&o.stdout));
    }
    let Some(o) = crate::platform::bg("ss").args(["-ltnpH"]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok() else { return vec![] };
    parse_ss(&String::from_utf8_lossy(&o.stdout))
}

/// `ss -ltnpH`: "LISTEN 0 511 127.0.0.1:5173 0.0.0.0:* users:(("node",pid=1234,fd=20))". Only the user's own
/// processes carry a pid, which is all Cove needs.
fn parse_ss(out: &str) -> Vec<(u16, u32)> {
    let mut v: Vec<(u16, u32)> = out
        .lines()
        .filter_map(|l| {
            let local = l.split_whitespace().nth(3)?;
            let port = local.rsplit(':').next()?.parse().ok()?;
            let pid = l.split("pid=").nth(1)?.split([',', ')']).next()?.parse().ok()?;
            Some((port, pid))
        })
        .collect();
    v.sort();
    v.dedup(); // IPv4 and IPv6 of one server
    v
}

/// `netstat -ano -p TCP`: "  TCP    0.0.0.0:5173    0.0.0.0:0    LISTENING    1234".
fn parse_netstat(out: &str) -> Vec<(u16, u32)> {
    let mut v: Vec<(u16, u32)> = out
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            (f.len() == 5 && f[3] == "LISTENING").then_some(())?;
            Some((f[1].rsplit(':').next()?.parse().ok()?, f[4].parse().ok()?))
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Servers listening from inside a project, by project root. `home` (the home folder) is never a match:
/// half the desktop runs from there.
/// `sys` must have processes with their folders loaded (the agent watcher's does).
pub fn servers(sys: &sysinfo::System, roots: &[String], home: &str) -> HashMap<String, Vec<Server>> {
    use sysinfo::Pid;
    let ports = listening();
    let roots: Vec<String> = roots.iter().filter(|r| r.as_str() != home).cloned().collect();
    let mut out: HashMap<String, Vec<Server>> = HashMap::new();
    for (port, pid) in ports {
        let Some(p) = sys.process(Pid::from_u32(pid)) else { continue };
        if crate::live::tool_of_process(&p.name().to_string_lossy(), p.cmd()).is_some() {
            continue; // a coding agent's own port (e.g. Claude Code's IDE link) is not the project's server
        }
        let Some(cwd) = p.cwd().map(|c| crate::scan::norm(&c.to_string_lossy())) else { continue };
        if let Some(root) = crate::live::project_of(&cwd, &roots) {
            let name = p.name().to_string_lossy().trim_end_matches(".exe").to_string();
            let list = out.entry(root.clone()).or_default();
            if !list.iter().any(|s| s.port == port) {
                list.push(Server { port, name });
            }
        }
    }
    out
}

/// Running Docker Compose containers by project root (the compose file's folder), if Docker is there.
pub fn containers(roots: &[String]) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    if crate::launch::which("docker").is_none() {
        return out;
    }
    let fmt = r#"{{.Label "com.docker.compose.project.working_dir"}}	{{.Names}}"#;
    let Some(o) = crate::platform::bg("docker").args(["ps", "--format", fmt]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok() else { return out };
    for l in String::from_utf8_lossy(&o.stdout).lines() {
        let Some((dir, name)) = l.split_once('\t') else { continue };
        if let Some(root) = crate::live::project_of(&crate::scan::norm(dir), roots) {
            out.entry(root.clone()).or_default().push(name.to_string());
        }
    }
    out
}

#[derive(Clone, Debug, Default)]
pub struct Remote {
    pub prs: Vec<(u64, String, String)>, // number, title, url
    pub ci: Option<(String, String, String)>, // passing | failing | running, workflow name, url
}

/// Open pull requests and the latest CI run on GitHub, through the GitHub CLI (it knows the repo from git).
pub fn remote(root: &str) -> Result<Remote, String> {
    if crate::launch::which("gh").is_none() {
        return Err("Install the GitHub CLI (gh) to see pull requests and CI.".into());
    }
    let gh = |args: &[&str]| -> Result<Value, String> {
        let o = crate::platform::bg("gh").args(args).current_dir(root).stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
        if !o.status.success() {
            let e = String::from_utf8_lossy(&o.stderr);
            return Err(if e.contains("auth login") { "Sign in to GitHub: run gh auth login.".into() } else { e.lines().next().unwrap_or("gh failed").to_string() });
        }
        serde_json::from_slice(&o.stdout).map_err(|e| e.to_string())
    };
    let prs = gh(&["pr", "list", "--state", "open", "--limit", "5", "--json", "number,title,url"])?;
    let runs = gh(&["run", "list", "--limit", "1", "--json", "status,conclusion,workflowName,url"])?;
    Ok(Remote {
        prs: prs.as_array().into_iter().flatten().filter_map(|p| Some((p["number"].as_u64()?, p["title"].as_str()?.to_string(), p["url"].as_str()?.to_string()))).collect(),
        ci: runs.as_array().and_then(|a| a.first()).map(|r| {
            let state = if r["status"] != "completed" { "running" } else if r["conclusion"] == "success" { "passing" } else { "failing" };
            (state.to_string(), r["workflowName"].as_str().unwrap_or("").to_string(), r["url"].as_str().unwrap_or("").to_string())
        }),
    })
}

/// Bytes in a folder tree (symlinks not followed). Stops after `cap` entries: (bytes, whether it stopped early).
pub fn size(root: &Path, cap: usize) -> (u64, bool) {
    let (mut total, mut seen, mut stack) = (0u64, 0usize, vec![root.to_path_buf()]);
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            seen += 1;
            if seen > cap {
                return (total, true);
            }
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                stack.push(e.path());
            } else if t.is_file() {
                total += e.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    (total, false)
}

/// "1.4 GB", "820 MB", "12 KB".
pub fn bytes(b: u64) -> String {
    match b {
        b if b >= 1_000_000_000 => format!("{:.1} GB", b as f64 / 1e9),
        b if b >= 1_000_000 => format!("{:.0} MB", b as f64 / 1e6),
        b => format!("{:.0} KB", b as f64 / 1e3),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ports_from_ss_and_netstat() {
        let ss = "LISTEN 0 511 127.0.0.1:5173 0.0.0.0:* users:((\"node\",pid=1234,fd=20))\nLISTEN 0 511 [::1]:5173 [::]:* users:((\"node\",pid=1234,fd=21))\nLISTEN 0 128 0.0.0.0:22 0.0.0.0:*\n";
        assert_eq!(parse_ss(ss), vec![(5173, 1234)]);
        let ns = "\r\nActive Connections\r\n\r\n  Proto  Local Address          Foreign Address        State           PID\r\n  TCP    0.0.0.0:135            0.0.0.0:0              LISTENING       1012\r\n  TCP    127.0.0.1:5173         0.0.0.0:0              LISTENING       4242\r\n  TCP    127.0.0.1:50000        127.0.0.1:5173         ESTABLISHED     77\r\n";
        assert_eq!(parse_netstat(ns), vec![(135, 1012), (5173, 4242)]);
    }
    #[test]
    fn sizes_read_plainly() {
        assert_eq!(bytes(1_400_000_000), "1.4 GB");
        assert_eq!(bytes(820_000_000), "820 MB");
        assert_eq!(bytes(12_000), "12 KB");
    }
}

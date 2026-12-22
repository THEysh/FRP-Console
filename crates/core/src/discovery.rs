use std::collections::HashMap;
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListeningPort {
    pub port: u16,
    pub bind_addr: String,
    pub pid: u32,
    pub process_name: String,
    pub loopback_only: bool,
}

/// 扫描本机 TCP 监听端口（跨平台：Windows netstat+tasklist / macOS lsof / Linux ss）
pub fn scan_listening_ports() -> Vec<ListeningPort> {
    #[cfg(windows)]
    {
        scan_listening_ports_windows()
    }
    #[cfg(target_os = "macos")]
    {
        scan_listening_ports_macos()
    }
    #[cfg(target_os = "linux")]
    {
        scan_listening_ports_linux()
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        vec![]
    }
}

#[cfg(windows)]
fn scan_listening_ports_windows() -> Vec<ListeningPort> {
    let pid_names = collect_pid_names();
    let mut cmd = Command::new("netstat");
    cmd.args(["-ano", "-p", "tcp"]);
    cmd.creation_flags(CREATE_NO_WINDOW);

    let Ok(output) = cmd.output() else {
        return vec![];
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut by_key: HashMap<(u16, u32), ListeningPort> = HashMap::new();

    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 5 {
            continue;
        }
        if !parts[0].eq_ignore_ascii_case("TCP") {
            continue;
        }
        if !parts[3].eq_ignore_ascii_case("LISTENING") {
            continue;
        }
        let Some((addr, port)) = split_host_port(parts[1]) else {
            continue;
        };
        if port == 0 {
            continue;
        }
        let pid: u32 = parts[4].parse().unwrap_or(0);
        let loopback = addr == "127.0.0.1" || addr == "::1" || addr == "[::1]";
        let process_name = pid_names
            .get(&pid)
            .cloned()
            .unwrap_or_else(|| if pid == 4 { "System".into() } else { format!("PID {}", pid) });

        insert_or_merge(&mut by_key, port, pid, addr, process_name, loopback);
    }

    let mut list: Vec<ListeningPort> = by_key.into_values().collect();
    list.sort_by_key(|p| (p.port, p.pid));
    list
}

#[cfg(target_os = "macos")]
fn scan_listening_ports_macos() -> Vec<ListeningPort> {
    let Ok(output) = Command::new("lsof")
        .args(["-nP", "-iTCP", "-sTCP:LISTEN"])
        .output()
    else {
        return vec![];
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut by_key: HashMap<(u16, u32), ListeningPort> = HashMap::new();
    for line in text.lines().skip(1) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 9 {
            continue;
        }
        let process_name = parts[0].to_string();
        let pid: u32 = parts[1].parse().unwrap_or(0);
        let endpoint = parts[8];
        let Some((addr, port)) = split_host_port(endpoint) else {
            continue;
        };
        if port == 0 {
            continue;
        }
        let loopback = addr == "127.0.0.1" || addr == "::1" || addr == "[::1]";
        insert_or_merge(&mut by_key, port, pid, addr, process_name, loopback);
    }
    let mut list: Vec<ListeningPort> = by_key.into_values().collect();
    list.sort_by_key(|p| (p.port, p.pid));
    list
}

#[cfg(target_os = "linux")]
fn scan_listening_ports_linux() -> Vec<ListeningPort> {
    let Ok(output) = Command::new("ss").args(["-tlnpH"]).output() else {
        return vec![];
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut by_key: HashMap<(u16, u32), ListeningPort> = HashMap::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 4 {
            continue;
        }
        let Some((addr, port)) = split_host_port(parts[3]) else {
            continue;
        };
        if port == 0 {
            continue;
        }
        let extra = parts.get(5..).map(|s| s.join(" ")).unwrap_or_default();
        let process_name = extra
            .split('"')
            .nth(1)
            .map(ToString::to_string)
            .unwrap_or_else(|| "unknown".into());
        let pid = extra
            .split("pid=")
            .nth(1)
            .and_then(|s| s.split([',', ')']).next())
            .and_then(|n| n.parse::<u32>().ok())
            .unwrap_or(0);
        let loopback = addr == "127.0.0.1" || addr == "::1" || addr == "[::1]";
        insert_or_merge(&mut by_key, port, pid, addr, process_name, loopback);
    }
    let mut list: Vec<ListeningPort> = by_key.into_values().collect();
    list.sort_by_key(|p| (p.port, p.pid));
    list
}

fn insert_or_merge(
    by_key: &mut HashMap<(u16, u32), ListeningPort>,
    port: u16,
    pid: u32,
    addr: String,
    process_name: String,
    loopback: bool,
) {
    by_key
        .entry((port, pid))
        .and_modify(|e| {
            if !loopback {
                e.loopback_only = false;
                e.bind_addr = addr.clone();
            }
        })
        .or_insert(ListeningPort {
            port,
            bind_addr: addr,
            pid,
            process_name,
            loopback_only: loopback,
        });
}

/// 统计各本机监听端口当前的活跃 TCP 连接数（ESTABLISHED），用于代理行与 KPI 实时连接监控
pub fn count_established_by_local_port() -> HashMap<u16, u32> {
    let mut counts: HashMap<u16, u32> = HashMap::new();
    #[cfg(windows)]
    {
        let mut cmd = Command::new("netstat");
        cmd.args(["-ano", "-p", "tcp"]);
        cmd.creation_flags(CREATE_NO_WINDOW);
        if let Ok(output) = cmd.output() {
            let text = String::from_utf8_lossy(&output.stdout);
            for line in text.lines() {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() >= 4
                    && parts[0].eq_ignore_ascii_case("TCP")
                    && parts[3].eq_ignore_ascii_case("ESTABLISHED")
                    && let Some((_, port)) = split_host_port(parts[1])
                {
                    *counts.entry(port).or_insert(0) += 1;
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(output) = Command::new("ss").args(["-tnH", "state", "established"]).output() {
            let text = String::from_utf8_lossy(&output.stdout);
            for line in text.lines() {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() >= 4
                    && let Some((_, port)) = split_host_port(parts[3])
                {
                    *counts.entry(port).or_insert(0) += 1;
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(output) = Command::new("lsof")
            .args(["-nP", "-iTCP", "-sTCP:ESTABLISHED"])
            .output()
        {
            let text = String::from_utf8_lossy(&output.stdout);
            for line in text.lines().skip(1) {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() >= 9
                    && let Some(local) = parts[8].split("->").next()
                    && let Some((_, port)) = split_host_port(local)
                {
                    *counts.entry(port).or_insert(0) += 1;
                }
            }
        }
    }
    counts
}

fn split_host_port(endpoint: &str) -> Option<(String, u16)> {
    let idx = endpoint.rfind(':')?;
    let host = endpoint[..idx].trim().to_string();
    let port = endpoint[idx + 1..].trim().parse::<u16>().ok()?;
    Some((host, port))
}

#[cfg(windows)]
fn collect_pid_names() -> HashMap<u32, String> {
    let mut map = HashMap::new();
    let mut cmd = Command::new("tasklist");
    cmd.args(["/FO", "CSV", "/NH"]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let Ok(output) = cmd.output() else {
        return map;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        let cols: Vec<&str> = line.split("\",\"").collect();
        if cols.len() >= 2 {
            let name = cols[0].trim_matches('"').to_string();
            if let Ok(pid) = cols[1].trim_matches('"').parse::<u32>() {
                map.insert(pid, name);
            }
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_ipv4_and_ipv6_endpoints() {
        assert_eq!(split_host_port("127.0.0.1:8080"), Some(("127.0.0.1".into(), 8080)));
        assert_eq!(split_host_port("[::1]:44881"), Some(("[::1]".into(), 44881)));
        assert_eq!(split_host_port("0.0.0.0:3389"), Some(("0.0.0.0".into(), 3389)));
    }
}

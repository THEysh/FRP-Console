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

/// 扫描本机 TCP 监听端口（Windows 使用 netstat -ano -p tcp + tasklist，静默无弹窗）
pub fn scan_listening_ports() -> Vec<ListeningPort> {
    let pid_names = collect_pid_names();
    let mut cmd = Command::new("netstat");
    cmd.args(["-ano", "-p", "tcp"]);
    #[cfg(windows)]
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

    let mut list: Vec<ListeningPort> = by_key.into_values().collect();
    list.sort_by_key(|p| (p.port, p.pid));
    list
}

fn split_host_port(endpoint: &str) -> Option<(String, u16)> {
    let idx = endpoint.rfind(':')?;
    let host = endpoint[..idx].trim().to_string();
    let port = endpoint[idx + 1..].trim().parse::<u16>().ok()?;
    Some((host, port))
}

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

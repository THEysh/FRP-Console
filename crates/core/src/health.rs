use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use crate::frpc::RuntimeProxyStatus;
use crate::models::{CaddySyncState, GatewayMode, HealthStatus, ProxyItem, ProxyType, ServerConnection};

/// 域名 DNS A/AAAA 记录指向检查结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DnsCheckResult {
    /// 已解析且至少一条记录命中目标服务器 IP
    Matched { resolved_ips: Vec<String> },
    /// 已有解析记录，但与目标服务器 IP 不一致（例如仍指向旧服务器或套了代理）
    Mismatch {
        resolved_ips: Vec<String>,
        expected_ip: String,
    },
    /// 未查到任何解析记录
    NotResolved { detail: String },
}

/// 主动核对域名 DNS 是否指向目标服务器（支持裸域名、带协议 URL 及 `*.example.com` 泛域名）
pub fn check_domain_dns(domain: &str, expected_host: &str) -> DnsCheckResult {
    let clean = strip_domain_host(domain);
    if clean.is_empty() {
        return DnsCheckResult::NotResolved {
            detail: "域名为空".into(),
        };
    }
    let query_host = if let Some(rest) = clean.strip_prefix("*.") {
        format!("frp-dns-probe.{}", rest)
    } else {
        clean.clone()
    };

    let expected_ips = resolve_host_ips(expected_host);
    let expected_display = expected_ips
        .iter()
        .next()
        .cloned()
        .unwrap_or_else(|| expected_host.trim().to_string());

    let resolved = match (query_host.as_str(), 80u16).to_socket_addrs() {
        Ok(iter) => {
            let mut ips = Vec::new();
            let mut seen = HashSet::new();
            for addr in iter {
                let ip = addr.ip().to_string();
                if seen.insert(ip.clone()) {
                    ips.push(ip);
                }
            }
            ips
        }
        Err(e) => {
            return DnsCheckResult::NotResolved {
                detail: e.to_string(),
            };
        }
    };

    if resolved.is_empty() {
        return DnsCheckResult::NotResolved {
            detail: "未返回任何 A/AAAA 记录".into(),
        };
    }

    if expected_ips.is_empty() || resolved.iter().any(|ip| expected_ips.contains(ip)) {
        DnsCheckResult::Matched {
            resolved_ips: resolved,
        }
    } else {
        DnsCheckResult::Mismatch {
            resolved_ips: resolved,
            expected_ip: expected_display,
        }
    }
}

fn resolve_host_ips(host: &str) -> HashSet<String> {
    let trimmed = host.trim();
    let mut set = HashSet::new();
    if trimmed.is_empty() {
        return set;
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        set.insert(ip.to_string());
        return set;
    }
    if let Ok(iter) = (trimmed, 80u16).to_socket_addrs() {
        for addr in iter {
            set.insert(addr.ip().to_string());
        }
    }
    set
}

fn strip_domain_host(input: &str) -> String {
    let mut s = input.trim();
    if let Some(rest) = s.strip_prefix("https://") {
        s = rest;
    } else if let Some(rest) = s.strip_prefix("http://") {
        s = rest;
    }
    if let Some((host_port, _)) = s.split_once('/') {
        s = host_port;
    }
    if let Some((host, _)) = s.split_once(':') {
        s = host;
    }
    s.trim().to_ascii_lowercase()
}

/// 三层健康检查（Layer 1 本机端口 → Layer 2 frpc 隧道状态 → Layer 3 DNS 指向与公网可达诊断）
pub fn check_proxy_health(
    item: &ProxyItem,
    conn: &ServerConnection,
    runtime_map: Option<&HashMap<String, RuntimeProxyStatus>>,
) -> HealthStatus {
    // Layer 1: 本机端口连通性
    let t0 = Instant::now();
    if let Err(err) = tcp_probe(&item.local_ip, item.local_port, Duration::from_millis(1200)) {
        return HealthStatus::Unhealthy(format!("本地端口不可达 ({})", err));
    }
    let local_ms = t0.elapsed().as_millis() as u32;

    // Layer 2: 隧道注册状态
    if !conn.tunnel_running {
        return HealthStatus::Warning("隧道未运行".into());
    }
    if let Some(map) = runtime_map {
        match map.get(&item.name) {
            Some(st) if st.status.eq_ignore_ascii_case("running") => {}
            Some(st) if !st.err.is_empty() => {
                return HealthStatus::Unhealthy(format!("隧道异常: {}", st.err));
            }
            Some(st) => {
                return HealthStatus::Warning(format!("隧道状态: {}", st.status));
            }
            None => {
                return HealthStatus::Warning("隧道同步中".into());
            }
        }
    }

    // Layer 3: 公网可达、DNS 指向与 Caddy 精确归因
    if matches!(item.caddy_sync, CaddySyncState::Pending { .. }) {
        return HealthStatus::Warning("尚未同步到 Caddy".into());
    }

    match item.proxy_type {
        ProxyType::Tcp => {
            let Some(rp) = item.remote_port else {
                return HealthStatus::Warning("未配置远端端口".into());
            };
            let t1 = Instant::now();
            match tcp_probe(&conn.host, rp, Duration::from_millis(2200)) {
                Ok(()) => HealthStatus::Healthy {
                    latency_ms: local_ms + t1.elapsed().as_millis() as u32,
                },
                Err(_) => HealthStatus::Unhealthy(format!("公网端口 {} 不可达（请检查云防火墙）", rp)),
            }
        }
        ProxyType::Udp => HealthStatus::Healthy {
            latency_ms: local_ms,
        },
        ProxyType::Http | ProxyType::Https => {
            if item.public_address.trim().is_empty() {
                return HealthStatus::Warning("未配置公网域名".into());
            }
            let t1 = Instant::now();
            let agent = ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(3))
                .timeout(Duration::from_secs(6))
                .build();
            // 优先用 HEAD 轻探测（零响应体下载，视频串流高负载下也能稳定毫秒返回），仅 405 时降级 GET
            let resp = match agent.head(&item.public_address).call() {
                Err(ureq::Error::Status(405, _)) => agent.get(&item.public_address).call(),
                other => other,
            };
            let ms = local_ms + t1.elapsed().as_millis() as u32;
            match resp {
                Ok(_) => HealthStatus::Healthy { latency_ms: ms },
                Err(ureq::Error::Status(code, _)) => {
                    if code == 404 {
                        HealthStatus::Warning("路径 404（隧道已通）".into())
                    } else if code < 500 {
                        HealthStatus::Healthy { latency_ms: ms }
                    } else {
                        HealthStatus::Unhealthy(format!("公网返回 HTTP {}", code))
                    }
                }
                Err(ureq::Error::Transport(t)) => {
                    // 优先做 DNS 精确归因：区分「未解析」与「A 记录指向了错误 IP」
                    match check_domain_dns(&item.public_address, &conn.host) {
                        DnsCheckResult::NotResolved { .. } => {
                            return HealthStatus::Unhealthy(format!(
                                "DNS 未解析（请将 A 记录指向 {}）",
                                conn.host
                            ));
                        }
                        DnsCheckResult::Mismatch {
                            resolved_ips,
                            expected_ip,
                        } => {
                            let cur = resolved_ips.first().map(String::as_str).unwrap_or("未知");
                            return HealthStatus::Unhealthy(format!(
                                "DNS 指向错误（当前 {}，应指向 {}）",
                                cur, expected_ip
                            ));
                        }
                        DnsCheckResult::Matched { .. } => {}
                    }

                    let msg = t.to_string();
                    let lower = msg.to_ascii_lowercase();
                    if conn.gateway_mode == GatewayMode::ManagedCaddy
                        && (lower.contains("internalerror")
                            || lower.contains("internal error")
                            || lower.contains("handshake")
                            || lower.contains("alert"))
                    {
                        HealthStatus::Warning("Caddy 证书未就绪".into())
                    } else if lower.contains("timed out") || lower.contains("timeout") {
                        HealthStatus::Unhealthy("公网探测超时".into())
                    } else {
                        HealthStatus::Unhealthy("公网 TLS/连接失败".into())
                    }
                }
            }
        }
    }
}

pub fn tcp_probe(host: &str, port: u16, timeout: Duration) -> std::io::Result<()> {
    let mut addrs: Vec<SocketAddr> = (host, port).to_socket_addrs()?.collect();
    if addrs.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "无法解析地址",
        ));
    }
    // 优先尝试 IPv4 地址（避免 Windows 下 "localhost" 先解析为 [::1] 导致仅绑定 127.0.0.1 的本地服务误报不可达）
    addrs.sort_by_key(|a| if a.is_ipv4() { 0 } else { 1 });
    let mut last_err = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(_) => return Ok(()),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "TCP 连接失败")
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dns_check_matches_and_detects_mismatch_for_loopback() {
        assert!(matches!(
            check_domain_dns("https://127.0.0.1/path", "127.0.0.1"),
            DnsCheckResult::Matched { .. }
        ));
        assert!(matches!(
            check_domain_dns("127.0.0.1", "8.8.8.8"),
            DnsCheckResult::Mismatch { .. }
        ));
    }
}

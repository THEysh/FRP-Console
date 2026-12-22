use std::collections::HashMap;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use crate::frpc::RuntimeProxyStatus;
use crate::models::{CaddySyncState, GatewayMode, HealthStatus, ProxyItem, ProxyType, ServerConnection};

/// 三层健康检查（Layer 1 本机端口 → Layer 2 frpc 隧道状态 → Layer 3 公网可达与 TLS 精确诊断）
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

    // Layer 3: 公网可达与 Caddy 精确归因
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
                Err(_) => HealthStatus::Unhealthy("公网端口不可达".into()),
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
            let resp = ureq::get(&item.public_address)
                .timeout(Duration::from_millis(3500))
                .call();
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
                    let msg = t.to_string();
                    let lower = msg.to_ascii_lowercase();
                    if conn.gateway_mode == GatewayMode::ManagedCaddy
                        && (lower.contains("internalerror")
                            || lower.contains("internal error")
                            || lower.contains("handshake")
                            || lower.contains("alert"))
                    {
                        HealthStatus::Warning("Caddy 证书未就绪".into())
                    } else if lower.contains("dns") || lower.contains("failed to lookup") {
                        HealthStatus::Unhealthy("域名未解析".into())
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
    let addrs: Vec<SocketAddr> = (host, port).to_socket_addrs()?.collect();
    let addr = addrs
        .into_iter()
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "无法解析地址"))?;
    TcpStream::connect_timeout(&addr, timeout).map(|_| ())
}

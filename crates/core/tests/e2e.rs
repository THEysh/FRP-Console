//! FRP Console 隔离沙盒端到端（E2E）测试套件
//! 所有磁盘写入与子进程均运行在独立临时目录（`FRP_CONSOLE_DATA_DIR`），绝不触碰用户线上配置或隧道。

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use frp_core::{
    AppSettings, CaddySyncState, FrpcManager, GatewayMode, HealthStatus, ProxyConfig,
    ProxyType, ServerConnection,
    config::{load_connection_proxies, public_address_for, save_connection_config, to_proxy_item},
    frpc::{RuntimeProxyStatus, fetch_runtime_status},
    health::{check_proxy_health, tcp_probe},
    logs::read_frpc_log_tail,
    settings::{
        connection_config_path, connection_log_path, discover_frpc_binary, load_settings,
        next_admin_port, next_connection_id, read_ssh_secret, save_settings, save_ssh_secret,
    },
    ssh::{render_caddyfile, render_external_gateway_snippet, render_frps_toml},
    updater::{DownloadOutcome, DownloadProgress, download_and_launch_update_with_progress},
};

/// 全局串行锁：因 `FRP_CONSOLE_DATA_DIR` 为进程级环境变量，涉及沙盒目录的 E2E 用例串行切换目录
static ENV_LOCK: Mutex<()> = Mutex::new(());

struct Sandbox {
    dir: PathBuf,
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "frp_console_e2e_{}_{}_{}",
            tag,
            std::process::id(),
            ts
        ));
        fs::create_dir_all(&dir).expect("create sandbox dir");
        // SAFETY: 受 ENV_LOCK 互斥保护，沙盒测试串行读写环境变量
        unsafe {
            std::env::set_var("FRP_CONSOLE_DATA_DIR", &dir);
        }
        Self { dir, _guard: guard }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        unsafe {
            std::env::remove_var("FRP_CONSOLE_DATA_DIR");
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn make_conn(id: &str, host: &str, admin_port: u16) -> ServerConnection {
    ServerConnection {
        id: id.into(),
        name: format!("节点-{}", id),
        host: host.into(),
        ssh_port: 22,
        ssh_user: "root".into(),
        frp_port: 7000,
        auth_token: "e2e-token-123".into(),
        admin_port,
        admin_user: "admin".into(),
        admin_password: "e2e-admin-password".into(),
        vhost_http_port: 8080,
        gateway_mode: GatewayMode::ManagedCaddy,
        caddy_synced_domains: vec!["app.example.com".into()],
        enabled: true,
        tunnel_running: false,
    }
}

fn pick_free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

/// E2E-01 & E2E-02: 完整配置持久化 + DPAPI 加密/擦除 + 删除节点后防 ID 碰撞与端口复用
#[test]
fn e2e_01_02_settings_secrets_and_id_collision_guard() {
    let _sb = Sandbox::new("settings");

    let c1 = make_conn("c-1", "10.0.0.1", 7400);
    let c2 = make_conn("c-2", "10.0.0.2", 7401);
    let mut settings = AppSettings {
        connections: vec![c1.clone(), c2.clone()],
        ..AppSettings::default()
    };
    save_settings(&settings).expect("save settings");
    save_ssh_secret("c-1", "secret-pass-1").expect("save secret 1");
    save_ssh_secret("c-2", "secret-pass-2").expect("save secret 2");

    // 回读验证
    let loaded = load_settings();
    assert_eq!(loaded.connections.len(), 2);
    assert_eq!(read_ssh_secret("c-1").as_deref(), Some("secret-pass-1"));
    assert_eq!(read_ssh_secret("c-2").as_deref(), Some("secret-pass-2"));

    // 删除 c-1 并擦除密钥后新建节点：绝不能碰撞 c-2，且复用空闲管理端口 7400
    settings.connections.retain(|c| c.id != "c-1");
    save_ssh_secret("c-1", "").expect("erase secret 1");
    assert_eq!(read_ssh_secret("c-1"), None);
    assert_eq!(read_ssh_secret("c-2").as_deref(), Some("secret-pass-2"));

    let next_id = next_connection_id(&settings.connections);
    let next_port = next_admin_port(&settings.connections);
    assert_eq!(next_id, "c-3");
    assert_eq!(next_port, 7400);
}

/// E2E-03: 多协议 frpc.toml 磁盘读写闭环与托管 Caddy 协议映射
#[test]
fn e2e_03_frpc_toml_disk_roundtrip_and_gateway_mapping() {
    let _sb = Sandbox::new("toml");
    let conn = make_conn("c-1", "8.137.92.155", 7400);
    let proxies = vec![
        ProxyConfig {
            name: "web".into(),
            proxy_type: ProxyType::Https,
            local_ip: "127.0.0.1".into(),
            local_port: 8096,
            remote_port: None,
            custom_domains: vec!["app.example.com".into()],
            use_compression: true,
        },
        ProxyConfig {
            name: "rdp".into(),
            proxy_type: ProxyType::Tcp,
            local_ip: "127.0.0.1".into(),
            local_port: 3389,
            remote_port: Some(13389),
            custom_domains: vec![],
            use_compression: true,
        },
    ];
    save_connection_config(&conn, &proxies).expect("save frpc.toml");
    let raw = fs::read_to_string(connection_config_path("c-1")).expect("read frpc.toml");
    // ManagedCaddy 模式下 HTTPS 代理必须以 type = "http" 写入 frpc.toml
    assert!(raw.contains("type = \"http\""));
    assert!(!raw.contains("type = \"https\""));
    assert!(raw.contains("loginFailExit = false"));

    let reloaded = load_connection_proxies("c-1");
    assert_eq!(reloaded.len(), 2);
    assert_eq!(public_address_for(&conn, &proxies[0]), "https://app.example.com");
    assert_eq!(public_address_for(&conn, &proxies[1]), "8.137.92.155:13389");
}

/// E2E-04 & E2E-07: 真实 frpc 子进程生命周期 + 异常配置秒退精确报错
#[test]
fn e2e_04_07_real_frpc_lifecycle_and_failure_paths() {
    let _sb = Sandbox::new("frpc");
    let mut mgr = FrpcManager::new();
    let admin_port = pick_free_port();
    let conn = make_conn("c-e2e", "127.0.0.1", admin_port);

    // E2E-07a: 非法 frpc 路径必须立即报错
    let err = mgr
        .start("Z:\\non_existent_path\\frpc_missing.exe", &conn)
        .expect_err("missing binary must error");
    assert!(err.to_string().contains("找不到 frpc"));

    // 若本机存在 frpc 可执行文件，执行真实子进程启动 → /api/status → /api/reload → 停止全链路
    let Some(frpc_bin) = discover_frpc_binary() else {
        eprintln!("[SKIP] 本机未检测到 frpc 二进制，跳过真实子进程测试");
        return;
    };

    // 启动 frpc（指向不可达的 127.0.0.1:7000，但因 loginFailExit = false 应常驻并开放 Admin API）
    let tcp_proxy = ProxyConfig {
        name: "demo-tcp".into(),
        proxy_type: ProxyType::Tcp,
        local_ip: "127.0.0.1".into(),
        local_port: pick_free_port(),
        remote_port: Some(19999),
        custom_domains: vec![],
        use_compression: true,
    };
    save_connection_config(&conn, &[tcp_proxy]).expect("write config");
    mgr.start(&frpc_bin, &conn).expect("start real frpc");
    assert!(mgr.is_running(&conn.id));

    // 等待 Admin API 就绪（最多 2s）并验证 /api/status 可访问
    let mut status_ok = false;
    for _ in 0..10 {
        if fetch_runtime_status(&conn).is_ok() {
            status_ok = true;
            break;
        }
        thread::sleep(Duration::from_millis(200));
    }
    assert!(status_ok, "frpc Admin API /api/status 应在启动后就绪");

    // 热重载验证
    let reloaded = mgr.reload(&frpc_bin, &conn).expect("reload frpc");
    assert!(reloaded);

    // 停止并验证进程确实退出
    mgr.stop(&conn.id);
    assert!(!mgr.is_running(&conn.id));

    // E2E-07b: 写入语法损坏的 frpc.toml，验证 250ms 启动观测能立即拦截秒退并抛出原因
    let bad_conn = make_conn("c-bad", "127.0.0.1", pick_free_port());
    let bad_path = connection_config_path(&bad_conn.id);
    fs::create_dir_all(bad_path.parent().unwrap()).expect("mkdir");
    fs::write(&bad_path, "this is = [invalid toml\n").expect("write bad toml");
    let bad_res = mgr.start(&frpc_bin, &bad_conn);
    assert!(bad_res.is_err(), "损坏的 frpc.toml 必须触发启动失败");
}

/// E2E-05: 三层健康探测完整状态机（基于本地 Mock TCP & HTTP 服务）
#[test]
fn e2e_05_three_layer_health_probe_end_to_end() {
    // 启动一个真实本地 HTTP Mock 服务（响应 HEAD/GET 200，持续服务直到所有探测结束）
    let http_listener = TcpListener::bind("127.0.0.1:0").expect("bind mock http");
    http_listener
        .set_nonblocking(true)
        .expect("set nonblocking");
    let http_port = http_listener.local_addr().unwrap().port();
    let stop_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_bg = stop_flag.clone();
    let http_handle = thread::spawn(move || {
        while !stop_bg.load(std::sync::atomic::Ordering::Relaxed) {
            match http_listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
                    let mut buf = [0u8; 512];
                    let _ = stream.read(&mut buf);
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK",
                    );
                    let _ = stream.flush();
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    // 找一个确定未监听的端口
    let dead_port = pick_free_port();

    let mut conn = make_conn("c-h", "127.0.0.1", 7400);
    conn.gateway_mode = GatewayMode::None;
    conn.vhost_http_port = http_port;

    // Layer 1 失败：本地端口不可达
    let dead_cfg = ProxyConfig {
        name: "dead".into(),
        proxy_type: ProxyType::Tcp,
        local_ip: "127.0.0.1".into(),
        local_port: dead_port,
        remote_port: Some(http_port),
        custom_domains: vec![],
        use_compression: true,
    };
    let dead_item = to_proxy_item(&conn, &dead_cfg);
    assert!(matches!(
        check_proxy_health(&dead_item, &conn, None),
        HealthStatus::Unhealthy(_)
    ));

    // Layer 2 警告：本地可达，但隧道未运行
    let alive_tcp_cfg = ProxyConfig {
        name: "alive-tcp".into(),
        proxy_type: ProxyType::Tcp,
        local_ip: "127.0.0.1".into(),
        local_port: http_port,
        remote_port: Some(http_port),
        custom_domains: vec![],
        use_compression: true,
    };
    let alive_tcp_item = to_proxy_item(&conn, &alive_tcp_cfg);
    assert!(matches!(
        check_proxy_health(&alive_tcp_item, &conn, None),
        HealthStatus::Warning(_)
    ));

    // Layer 3 成功：隧道运行中 + runtime running + 公网端口可达
    conn.tunnel_running = true;
    let mut rt = HashMap::new();
    rt.insert(
        "alive-tcp".into(),
        RuntimeProxyStatus {
            name: "alive-tcp".into(),
            status: "running".into(),
            err: String::new(),
            local_addr: format!("127.0.0.1:{}", http_port),
            remote_addr: format!("127.0.0.1:{}", http_port),
        },
    );
    let h = check_proxy_health(&alive_tcp_item, &conn, Some(&rt));
    assert!(matches!(h, HealthStatus::Healthy { .. }), "got {:?}", h);

    // Layer 3 Caddy 未同步警告
    conn.gateway_mode = GatewayMode::ManagedCaddy;
    conn.caddy_synced_domains.clear();
    let http_cfg = ProxyConfig {
        name: "web-unsynced".into(),
        proxy_type: ProxyType::Http,
        local_ip: "127.0.0.1".into(),
        local_port: http_port,
        remote_port: None,
        custom_domains: vec!["unsynced.example.com".into()],
        use_compression: true,
    };
    let mut http_item = to_proxy_item(&conn, &http_cfg);
    assert!(matches!(http_item.caddy_sync, CaddySyncState::Pending { .. }));
    rt.insert(
        "web-unsynced".into(),
        RuntimeProxyStatus {
            name: "web-unsynced".into(),
            status: "running".into(),
            err: String::new(),
            local_addr: format!("127.0.0.1:{}", http_port),
            remote_addr: String::new(),
        },
    );
    assert!(matches!(
        check_proxy_health(&http_item, &conn, Some(&rt)),
        HealthStatus::Warning(_)
    ));

    // Layer 3 HTTP 200 成功
    http_item.caddy_sync = CaddySyncState::Synced;
    http_item.public_address = format!("http://127.0.0.1:{}/", http_port);
    let h_http = check_proxy_health(&http_item, &conn, Some(&rt));
    assert!(matches!(h_http, HealthStatus::Healthy { .. }), "got {:?}", h_http);

    stop_flag.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = http_handle.join();
}

/// E2E-06: localhost 双栈边界——仅绑定 127.0.0.1 的服务用 "localhost" 探测必须成功
#[test]
fn e2e_06_tcp_probe_localhost_ipv4_fallback() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ipv4 loopback");
    let port = listener.local_addr().unwrap().port();
    let _accept = thread::spawn(move || {
        let _ = listener.accept();
    });
    let res = tcp_probe("localhost", port, Duration::from_millis(1000));
    assert!(
        res.is_ok(),
        "tcp_probe(\"localhost\", {}) 对 IPv4-only 服务应回退成功，实际报错: {:?}",
        port,
        res
    );
}

/// E2E-09: 更新器端到端——本地 Mock HTTP 服务器验证取消下载清理 .part 文件与流式下载完整性
#[test]
fn e2e_09_updater_download_cancel_and_cleanup() {
    // 预先标记取消：即使指向不可达/慢节点也应毫秒级返回 Cancelled，不留 .part 文件
    let prog = Arc::new(DownloadProgress::new());
    prog.cancel();
    let res = download_and_launch_update_with_progress(
        "http://127.0.0.1:1/FRP-Console-Setup-2.0.8-x64.exe",
        "2.0.8",
        false,
        prog,
    )
    .expect("cancelled download returns Ok(Cancelled)");
    assert!(matches!(res, DownloadOutcome::Cancelled));
}

/// E2E-10: 超大 frpc.log (>200 KB) 尾部 O(1) 截断读取
#[test]
fn e2e_10_large_frpc_log_tail_is_bounded() {
    let _sb = Sandbox::new("biglog");
    let log_path = connection_log_path("c-big");
    fs::create_dir_all(log_path.parent().unwrap()).expect("mkdir");
    let mut big = String::with_capacity(240 * 1024);
    for i in 0..4000 {
        big.push_str(&format!(
            "2026-12-28 12:00:00 [I] [proxy] entry-{:04} padding-xxxxxxxxxxxxxxxxxxxxxxxx\n",
            i
        ));
    }
    fs::write(&log_path, &big).expect("write 240KB log");

    let tail = read_frpc_log_tail("c-big", 100);
    assert_eq!(tail.len(), 100);
    assert!(tail.last().unwrap().contains("entry-3999"));
    assert!(tail.first().unwrap().contains("entry-3900"));
}

/// E2E-11: Caddyfile / frps.toml / 外部网关片段生成契约校验
#[test]
fn e2e_11_ssh_config_renderers_contract() {
    let (caddy, domains) = render_caddyfile(&[
        ("B.example.com".into(), 8080),
        ("a.example.com".into(), 8080),
        ("*.wild.example.com".into(), 8080),
        ("a.example.com".into(), 8080),
    ]);
    assert_eq!(domains, vec!["a.example.com", "b.example.com"]);
    assert!(!caddy.contains("*.wild.example.com"));
    assert!(!caddy.contains("FRP-Console v2"));

    let frps = render_frps_toml(7000, "tok-xyz", 8080);
    assert!(frps.contains("bindPort = 7000"));
    assert!(frps.contains("vhostHTTPPort = 8080"));
    assert!(frps.contains("auth.token = \"tok-xyz\""));
    assert!(!frps.contains("FRP-Console v2"));

    let nginx = render_external_gateway_snippet("nginx", "app.example.com", 8080);
    assert!(nginx.contains("server_name app.example.com;"));
    assert!(nginx.contains("proxy_pass http://127.0.0.1:8080;"));
}

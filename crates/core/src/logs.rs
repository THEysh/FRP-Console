use std::fs;

use crate::settings::connection_log_path;

/// 读取指定连接本地 `frpc.log` 的最后 `max_lines` 行
pub fn read_frpc_log_tail(conn_id: &str, max_lines: usize) -> Vec<String> {
    let path = connection_log_path(conn_id);
    let Ok(content) = fs::read_to_string(&path) else {
        return vec![];
    };
    let lines: Vec<String> = content.lines().map(|l| l.to_string()).collect();
    if lines.len() <= max_lines {
        lines
    } else {
        lines[lines.len() - max_lines..].to_vec()
    }
}

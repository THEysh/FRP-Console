use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::settings::connection_log_path;

/// 读取日志文件尾部最多 64 KB，避免长期运行后日志文件过大导致整文件加载引发内存峰值
const MAX_TAIL_BYTES: u64 = 64 * 1024;

fn read_tail_lines_from_path(path: &Path, max_lines: usize) -> Vec<String> {
    let Ok(mut file) = File::open(path) else {
        return vec![];
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let truncated = len > MAX_TAIL_BYTES;
    if truncated && file.seek(SeekFrom::End(-(MAX_TAIL_BYTES as i64))).is_err() {
        return vec![];
    }
    let mut buf = Vec::with_capacity(len.min(MAX_TAIL_BYTES) as usize);
    if file.read_to_end(&mut buf).is_err() {
        return vec![];
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines: Vec<String> = text.lines().map(|l| l.to_string()).collect();
    // 从文件中间 seek 读取时丢弃首行可能被截断的残片
    if truncated && !lines.is_empty() {
        lines.remove(0);
    }
    if lines.len() <= max_lines {
        lines
    } else {
        lines[lines.len() - max_lines..].to_vec()
    }
}

/// 读取指定连接本地 `frpc.log` 的最后 `max_lines` 行
pub fn read_frpc_log_tail(conn_id: &str, max_lines: usize) -> Vec<String> {
    let path = connection_log_path(conn_id);
    read_tail_lines_from_path(&path, max_lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_reader_caps_memory_on_large_log_file() {
        let tmp = std::env::temp_dir().join("frp_console_tail_test.log");
        let mut content = String::new();
        for i in 0..3000 {
            content.push_str(&format!("2026-12-23 12:00:00 [I] line-{:04} payload-padding-0123456789\n", i));
        }
        std::fs::write(&tmp, &content).expect("write");
        let tail = read_tail_lines_from_path(&tmp, 50);
        let _ = std::fs::remove_file(&tmp);

        assert_eq!(tail.len(), 50);
        assert!(tail.last().unwrap().contains("line-2999"));
        assert!(tail.first().unwrap().contains("line-2950"));
    }
}

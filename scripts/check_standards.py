#!/usr/bin/env python3
"""FRP Console 代码规范自动化门禁检查脚本（对应 DEVELOPMENT.md 红线）"""

import os
import re
import sys

MAX_FILE_PROD_LINES = 850
MAX_FN_PROD_LINES = 300

PANIC_PATTERNS = [".unwrap()", ".expect(", "todo!(", "unimplemented!(", "panic!("]


def audit() -> list[str]:
    violations: list[str] = []

    for root, dirs, files in os.walk("crates"):
        # 跳过集成测试目录（仅检查 src/ 生产代码）
        dirs[:] = [d for d in dirs if d != "tests"]
        for fname in sorted(files):
            if not fname.endswith(".rs"):
                continue
            path = os.path.join(root, fname).replace("\\", "/")
            with open(path, encoding="utf-8") as f:
                lines = f.readlines()

            # 截断到 #[cfg(test)] 之前，仅统计生产代码
            prod_end = len(lines)
            for idx, line in enumerate(lines):
                if line.strip().startswith("#[cfg(test)]"):
                    prod_end = idx
                    break
            prod_lines = lines[:prod_end]

            if len(prod_lines) > MAX_FILE_PROD_LINES:
                violations.append(
                    f"[FILE-LIMIT] {path}: 生产代码 {len(prod_lines)} 行 > {MAX_FILE_PROD_LINES} 行"
                )

            fn_starts: list[tuple[int, str]] = []
            for lineno, line in enumerate(prod_lines, 1):
                stripped = line.strip()
                if fname != "build.rs" and not stripped.startswith("//"):
                    for pat in PANIC_PATTERNS:
                        if pat in line:
                            violations.append(
                                f"[NO-PANIC] {path}:{lineno}: 生产代码禁止使用 `{pat}` -> {stripped}"
                            )
                if re.search(r"\$SUDO\s+[A-Z_]+=", line):
                    violations.append(
                        f"[SSH-ENV] {path}:{lineno}: 必须使用 `$SUDO env KEY=VAL` -> {stripped}"
                    )
                m = re.match(
                    r"^(\s*)(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+([a-zA-Z0-9_]+)",
                    line,
                )
                if m:
                    fn_starts.append((lineno, m.group(2)))

            for i, (start, name) in enumerate(fn_starts):
                end = fn_starts[i + 1][0] - 1 if i + 1 < len(fn_starts) else len(prod_lines)
                span = end - start + 1
                if span > MAX_FN_PROD_LINES:
                    violations.append(
                        f"[FN-LIMIT] {path}:{start} fn {name}: {span} 行 > {MAX_FN_PROD_LINES} 行"
                    )

    return violations


def main() -> int:
    violations = audit()
    if violations:
        print(f"代码规范检查未通过，共发现 {len(violations)} 项违规：")
        for v in violations:
            print("  -", v)
        return 1
    print("OK: 代码规范检查全部通过（0 panic / 0 SSH env 隐患 / 所有文件 <= 850 行 / 所有函数 <= 300 行）")
    return 0


if __name__ == "__main__":
    sys.exit(main())

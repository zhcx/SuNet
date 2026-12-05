import { spawnSync } from "node:child_process";

const isWindows = process.platform === "win32";
const candidates = isWindows ? ["py", "python3", "python"] : ["python3", "python"];
let python;

for (const candidate of candidates) {
  const prefix = isWindows && candidate === "py" ? ["-3"] : [];
  const check = spawnSync(candidate, [...prefix, "-c", "import sys; raise SystemExit(0 if sys.version_info >= (3, 8) else 1)"], { stdio: "ignore" });
  if (check.status === 0) {
    python = [candidate, ...prefix];
    break;
  }
}

if (!python) {
  console.error("未找到 Python 3.8+；请安装 Python 3 后重试。");
  process.exit(1);
}

const result = spawnSync(python[0], [...python.slice(1), "-m", "unittest", "discover", "-s", "src-tauri/resources/netopt/tests", "-v"], { stdio: "inherit" });
if (result.error) console.error(result.error.message);
process.exit(result.status ?? 1);

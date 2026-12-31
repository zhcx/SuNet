#!/usr/bin/env node
// 下载并校验内置 Mihomo 内核 sidecar（用于 Tauri externalBin 打包）
// 用法：
//   node scripts/fetch-mihomo.mjs [rust-target-triple] [--force]
// 支持目标：
//   - x86_64-pc-windows-msvc (默认 Windows)
//   - aarch64-apple-darwin
//   - x86_64-apple-darwin

import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "..");
const binDir = path.join(repoRoot, "src-tauri", "binaries");

const MIHOMO_VERSION = "v1.19.36";

const TARGETS = {
  "x86_64-pc-windows-msvc": {
    url: `https://github.com/MetaCubeX/mihomo/releases/download/${MIHOMO_VERSION}/mihomo-windows-amd64-compatible-${MIHOMO_VERSION}.zip`,
    archiveSha256: "db4f54de11ebc2e8dcfeb1fe5bee722a4cdcafe66c5f79fc652a55ad98911609",
    archiveKind: "zip",
    outName: "mihomo-x86_64-pc-windows-msvc.exe",
    innerHint: ".exe",
  },
  "aarch64-apple-darwin": {
    url: `https://github.com/MetaCubeX/mihomo/releases/download/${MIHOMO_VERSION}/mihomo-darwin-arm64-${MIHOMO_VERSION}.gz`,
    archiveSha256: "49ef7ee8877093f645c1c3b233af7846411591fca2c02c95e9626ae558536acb",
    archiveKind: "gz",
    outName: "mihomo-aarch64-apple-darwin",
  },
  "x86_64-apple-darwin": {
    url: `https://github.com/MetaCubeX/mihomo/releases/download/${MIHOMO_VERSION}/mihomo-darwin-amd64-compatible-${MIHOMO_VERSION}.gz`,
    archiveSha256: "36cd7990fe964a73fc17d0cfa7faf95e29e2d4cdfbd7c810bdb395f3e34c3f63",
    archiveKind: "gz",
    outName: "mihomo-x86_64-apple-darwin",
  },
};

function hostTriple() {
  if (process.platform === "win32") return "x86_64-pc-windows-msvc";
  if (process.platform === "darwin") {
    return process.arch === "arm64" ? "aarch64-apple-darwin" : "x86_64-apple-darwin";
  }
  throw new Error(`暂不支持自动识别当前平台：${process.platform}/${process.arch}`);
}

function sha256File(filePath) {
  const hash = createHash("sha256");
  hash.update(fs.readFileSync(filePath));
  return hash.digest("hex");
}

async function downloadTo(url, dest) {
  try {
    const res = await fetch(url, {
      redirect: "follow",
      headers: { "User-Agent": "SuNet-Build/1.0" },
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const buf = Buffer.from(await res.arrayBuffer());
    fs.writeFileSync(dest, buf);
    return buf.length;
  } catch (err) {
    // Windows 下 Node fetch 默认不走系统代理，回退至 curl（支持 HTTPS_PROXY/HTTP_PROXY 或显式 --proxy） / gh release download
    const proxy = process.env.HTTPS_PROXY || process.env.https_proxy || process.env.HTTP_PROXY || process.env.http_proxy || "";
    const curlArgs = ["-fL", "--retry", "2", "--connect-timeout", "20"];
    if (proxy) curlArgs.push("-x", proxy);
    curlArgs.push("-o", dest, url);
    try {
      execFileSync("curl", curlArgs, { stdio: "inherit" });
      return fs.statSync(dest).size;
    } catch {
      const m = url.match(/github\.com\/([^/]+\/[^/]+)\/releases\/download\/([^/]+)\/(.+)$/);
      if (m) {
        execFileSync(
          "gh",
          ["release", "download", m[2], "--repo", m[1], "--pattern", m[3], "--output", dest, "--clobber"],
          { stdio: "inherit" },
        );
        return fs.statSync(dest).size;
      }
      throw new Error(`下载失败：${err.message}`);
    }
  }
}

async function main() {
  const args = process.argv.slice(2);
  const force = args.includes("--force");
  const tripleArg = args.find((a) => !a.startsWith("-"))?.trim();
  const triple = tripleArg || hostTriple();
  const spec = TARGETS[triple];
  if (!spec) {
    throw new Error(`不支持的目标三元组：${triple}（可选：${Object.keys(TARGETS).join(", ")}）`);
  }

  fs.mkdirSync(binDir, { recursive: true });
  const outPath = path.join(binDir, spec.outName);
  const metaPath = `${outPath}.meta.json`;

  if (!force && fs.existsSync(outPath) && fs.existsSync(metaPath)) {
    try {
      const meta = JSON.parse(fs.readFileSync(metaPath, "utf8"));
      if (meta.version === MIHOMO_VERSION && meta.archiveSha256 === spec.archiveSha256) {
        const curHash = sha256File(outPath);
        if (curHash === meta.binarySha256) {
          console.log(`[fetch-mihomo] 已就绪：${spec.outName} (${MIHOMO_VERSION}, sha256=${curHash.slice(0, 16)}...)`);
          return;
        }
      }
    } catch {
      /* 重新下载 */
    }
  }

  const tmpDir = fs.mkdtempSync(path.join(binDir, ".tmp-"));
  const archivePath = path.join(tmpDir, spec.archiveKind === "zip" ? "mihomo.zip" : "mihomo.gz");

  try {
    console.log(`[fetch-mihomo] 正在下载 ${triple} (${MIHOMO_VERSION})...`);
    const bytes = await downloadTo(spec.url, archivePath);
    const gotHash = sha256File(archivePath);
    if (gotHash.toLowerCase() !== spec.archiveSha256.toLowerCase()) {
      throw new Error(
        `SHA-256 校验失败！期望 ${spec.archiveSha256}，实际 ${gotHash}`,
      );
    }
    console.log(`[fetch-mihomo] 归档校验通过（${(bytes / 1024 / 1024).toFixed(2)} MiB）`);

    if (spec.archiveKind === "zip") {
      const extractDir = path.join(tmpDir, "out");
      fs.mkdirSync(extractDir, { recursive: true });
      if (process.platform === "win32") {
        execFileSync(
          "pwsh",
          ["-NoProfile", "-Command", `Expand-Archive -LiteralPath '${archivePath}' -DestinationPath '${extractDir}' -Force`],
          { stdio: "inherit" },
        );
      } else {
        execFileSync("unzip", ["-o", archivePath, "-d", extractDir], { stdio: "inherit" });
      }
      const exe = fs.readdirSync(extractDir).find((f) => f.toLowerCase().endsWith(spec.innerHint));
      if (!exe) throw new Error("压缩包中未找到 mihomo 可执行文件");
      fs.copyFileSync(path.join(extractDir, exe), outPath);
    } else {
      const buf = execFileSync("gzip", ["-dc", archivePath], { maxBuffer: 128 * 1024 * 1024 });
      fs.writeFileSync(outPath, buf);
      fs.chmodSync(outPath, 0o755);
    }

    if (process.platform !== "win32") {
      fs.chmodSync(outPath, 0o755);
    }

    const binarySha256 = sha256File(outPath);
    fs.writeFileSync(
      metaPath,
      JSON.stringify(
        {
          version: MIHOMO_VERSION,
          triple,
          archiveSha256: spec.archiveSha256,
          binarySha256,
        },
        null,
        2,
      ),
    );
    const sizeMb = (fs.statSync(outPath).size / 1024 / 1024).toFixed(2);
    console.log(`[fetch-mihomo] 已安装内置内核：${outPath} (${sizeMb} MiB, sha256=${binarySha256.slice(0, 16)}...)`);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(`[fetch-mihomo] 错误：${err.message}`);
  process.exit(1);
});

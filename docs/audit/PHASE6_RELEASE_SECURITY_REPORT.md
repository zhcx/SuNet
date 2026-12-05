# 阶段 6 报告：依赖管理与发布流程安全优化

> 日期：2026-12-05　平台：Windows（本机静态校验）　范围：`.github/workflows/release.yml`（重构）、`package.json`、`package-lock.json`、`src-tauri/Cargo.toml`、`src-tauri/Cargo.lock`、`src-tauri/tauri.macos.conf.json`

## 1. 结论摘要

- **CI 权限最小化**：工作流默认 `contents: read`；`build` 只读；仅 `publish` 与 `readme` 各自 `contents: write`。
- **构建 / 发布解耦**：`build` 只构建并上传工作流制品（artifact），不再直接接触 Release；`publish` 单独下载制品→建 Release→上传资产→生成 `SHA256SUMS.txt`→公开。
- **测试流程补齐**：流水线含 `cargo test --locked`、`cargo clippy --locked --all-targets`、`npm ci`、`npm run check`、`npm test`、`npm run test:py`、`npm run test:ui`、跨平台（Win/mac aarch64/mac x86_64）构建。
- **依赖锁定**：`package.json` 依赖全部为精确版本；`package-lock.json` 为 lockfileVersion 3（80 个包）；`Cargo.lock` 已提交；构建/测试均 `--locked`。`npm ci --dry-run` 通过。
- **第三方 Action 全部固定 commit SHA**（不写浮动 tag）。
- **供应链**：上传 `sbom-npm.cdx.json`（CycloneDX）、`cargo-metadata.json`（依赖清单）、`build-env.txt`（构建环境）；Release 附 `SHA256SUMS.txt`。
- **macOS 分发状态明确**：当前仓库**没有 Developer ID 证书与公证凭据**，本地/测试分发为 **ad-hoc 签名**；正式签名/公证需配置 secrets，未配置前**不伪称已完成**。

## 2. GitHub Actions 权限（前 → 后）

| 项 | 重构前 | 重构后 |
| --- | --- | --- |
| 工作流级 permissions | `contents: write`（所有 job 继承） | `contents: read`（默认只读） |
| build job | 继承写权限，用 tauri-action 直传 Release | `contents: read`，只跑测试+构建+`upload-artifact` |
| 发布 job | 无独立 job（散落在 build） | 独立 `publish`，`contents: write`，`needs: build` |
| README 同步 job | 继承写权限 | `contents: write`，`needs: publish` |
| 触发条件 | tag push + workflow_dispatch | 不变（**无 pull_request**，不可信 PR 拿不到发布凭据） |
| tag 输入校验 | 无 | build 首步 `case` 校验必须 `v[0-9]*` |

## 3. 第三方 Action 固定到 commit SHA

| Action | 引用（注释保留 tag） | commit SHA |
| --- | --- | --- |
| actions/checkout | v7 | `3d3c42e5aac5ba805825da76410c181273ba90b1` |
| actions/setup-node | v7 | `8fccf151e3ba8038c300f83b40c8fd1e94f9c5ce` |
| actions/setup-python | v6 | `ece7cb06caefa5fff74198d8649806c4678c61a1` |
| actions/upload-artifact | v4 | `ea165f8d65b6e75b540449e92b4886f43607fa02` |
| actions/download-artifact | v4 | `d3f86a106a0bac45b974a628896c90dbdf5c8093` |
| Swatinem/rust-cache | v2 | `d1527c8f67ef9af357290475d4af4b0fab8f12e0` |
| dtolnay/rust-toolchain | v1 | `683b588c487a69d01f6c6ddf40f036ff682cc2c8` |

（SHA 均通过 GitHub API `git/refs/tags/<tag>` 解析并解引用 annotated tag 得到真实 commit，见提交前的核对过程。）

## 4. 测试流程完整性

`release.yml` 的 build job 依次执行：

1. `npm ci`（严格按 lockfile，可复现）
2. `cargo test --locked`
3. `cargo clippy --locked --all-targets`（新增；历史告警信息性，不误伤发布）
4. `npm run test:py`（netopt Python 单测）
5. `npm run check`（tsc）
6. `npm test`（前端单测）
7. `npx playwright-core install chromium` + `npm run test:ui`（UI 回归）
8. `npm audit --omit=dev`（信息性，`continue-on-error`）
9. 生成 SBOM / 依赖清单 / 构建环境记录
10. `npm run tauri build -- <平台参数>` 构建安装包
11. `upload-artifact` 上传 bundle、Windows 免安装 exe、SBOM、依赖清单、构建环境

跨平台矩阵：Windows x64（NSIS+MSI）、macOS Apple Silicon（aarch64 dmg）、macOS Intel（x86_64 dmg）。

## 5. 依赖一致性与安全检查

- `package.json`（0.0.7）= `package-lock.json` 根版本（0.0.7）= `Cargo.toml`（0.0.7）= `Cargo.lock` sunet（0.0.7）= `tauri.conf.json`（0.0.7）：一致。
- 依赖版本全部精确固定（`@tauri-apps/api 2.12.1`、`@tauri-apps/cli 2.12.1`、`playwright-core 1.62.1`、`typescript 5.9.3`、`vite 7.1.7`），无 `^`/`~` 浮动。
- 无自定义 npm registry / cargo 源（`.npmrc`、`.cargo/config*` 均不存在），默认 npmjs + crates.io，源策略统一。
- `package-lock.json` 与 `Cargo.lock` 均纳入版本控制（未被 `.gitignore` 忽略）。
- `npm ci --dry-run`：**up to date**；`npm audit --omit=dev`：**found 0 vulnerabilities**（生产依赖无已知漏洞）。
- 本地未安装 `cargo audit`（`error: no such command: audit`）。建议人工/受控执行 `cargo install cargo-audit && cargo audit`，并在有网络时把结果纳入发布评审；**未安装前不得声称已完成 cargo 安全审计**。
- **未做任何依赖升级**：审计无告警，遵循“不为清告警盲目升级”。

## 6. SBOM 与供应链

- `sbom-npm.cdx.json`：npm 依赖的 CycloneDX SBOM（`npm sbom --sbom-format cyclonedx`；不可用时写占位说明，不影响发布）。
- `cargo-metadata.json`：`cargo metadata --locked` 的完整依赖图（Rust 侧完整 SBOM 可用 `cargo cyclonedx` 生成，需另行安装）。
- `build-env.txt`：记录 tag / runner / target / UTC 时间 / node / npm / rustc / cargo / commit。
- Release 资产附 `SHA256SUMS.txt`，供下载后校验完整性。

## 7. macOS 签名与公证

| 构建类型 | 当前状态 |
| --- | --- |
| 本地开发构建 | ad-hoc 签名（`tauri.macos.conf.json` `signingIdentity: "-"`），无公证 |
| 测试分发构建 | 同本地（ad-hoc），Gatekeeper 首次打开需右键/去隔离 |
| 正式用户分发构建 | **未配置**；需 Apple Developer ID Application 证书 + 公证凭据 |

工作流已预留 secrets 驱动的正式签名（Tauri v2 环境变量）：`APPLE_CERTIFICATE`、`APPLE_CERTIFICATE_PASSWORD`、`APPLE_SIGNING_IDENTITY`、`APPLE_ID`、`APPLE_PASSWORD`、`APPLE_TEAM_ID`。**配置后** Tauri 会做 Developer ID 签名 + Hardened Runtime + 公证 + stapling；**未配置时回退 ad-hoc，绝不伪称已正式签名**。此项须在 macOS 真机/受控 CI 实测 Gatekeeper 与 `spctl --assess`。

## 8. 验证方式与局限

- 本机为 Windows，**无法执行 GitHub Actions**。已验证：YAML 可被解析（PyYAML `safe_load` 通过）、三个 job 与各自 permissions 正确、11 处 `uses` 全部 40 位十六进制 SHA、`npm ci --dry-run` 通过、`npm audit --omit=dev` 0 漏洞、版本五处一致。
- **未验证（NOT RUN）**：真实 tag push 的端到端发布、GitHub 托管 runner 上的构建、Release 创建/上传、macOS 签名与公证、`gh release upload` 的多文件校验。以上需在受控仓库用 `workflow_dispatch` 对测试 tag 验证——**本次未创建任何真实 Release**。

## 9. 剩余风险

1. `upload-artifact` 的 `merge-multiple` 下，多平台同名文件（SBOM/依赖清单）会互相覆盖，仅保留一份（对发布资产无影响，因 bundle 文件名各平台不同）。
2. `npm sbom` 依赖 npm ≥ 10；Node 22 自带满足，若 runner 环境变化需回退占位逻辑（已写 fallback）。
3. `cargo clippy --locked --all-targets` 无 `-D warnings`，历史告警不会阻断发布（有意为之，避免误伤）。
4. `cargo audit` 尚未接入流水线；如需强门禁，可加 `rustsec/audit-check`（同样需固定 SHA）。
5. macOS 正式签名需真实 Apple 凭据，仓库当前不具备。

## 10. 变更文件

- `.github/workflows/release.yml`（重构：权限最小化、构建/发布分离、SHA 固定、测试补齐、SBOM/校验、签名 env）
- `docs/audit/REPAIR_PLAN.md`（追加阶段 6 状态）
- `docs/audit/PHASE6_RELEASE_SECURITY_REPORT.md`（本文件）

> 未修改 `package.json` / `package-lock.json` / `Cargo.toml` / `Cargo.lock` / `tauri.macos.conf.json` 的依赖与版本（保持锁定与一致）。

# RELEASE_CHECKLIST — SuNet 发布前检查清单

> 日期：2026-12-05　当前状态：**不建议立即公开发布**（Windows 可内部测试分发）

## 1. 代码质量与测试

- [x] `cargo fmt --check` 通过（exit 0）
- [x] `cargo test --locked` 通过（144 passed / 0 failed）
- [x] `cargo clippy --locked --all-targets` 通过（无新增告警，exit 0）
- [x] `npm ci` 通过（严格按 lockfile）
- [x] `npm run check` 通过
- [x] `npm test` 通过（7/7）
- [x] `npm run test:py` 通过（32/32）
- [x] `npm run test:ui` 通过（19/19）
- [ ] `cargo audit` —— **未执行（需安装）**
- [x] `npm audit --omit=dev` —— 0 漏洞

## 2. 安全

- [x] P0 提权/任意执行/TOCTOU/数据覆盖问题全部修复（12/12）
- [x] P1 事务/回滚/平台/订阅核心问题已修复（12/14；N1、N12 低危遗留）
- [x] 存量低危遗留已登记（N1/N10/N12）
- [x] CI 权限最小化（默认 read；仅 publish/readme 为 write）
- [x] 第三方 Action 固定 commit SHA
- [ ] macOS 正式签名 / 公证 —— **未配置（ad-hoc）**

## 3. 数据完整性

- [x] DNS 快照读失败即中止、回滚逐项回读
- [x] 代理快照 `proxy_existed` 真实记录、不误 `hard_clear`
- [x] Hosts 原子替换保 ACL、托管区块只改管理段
- [x] 订阅敏感变更强制确认、旧数据不静默覆盖
- [x] 快照唯一 ID + 排他原子写 + 校验和
- [x] 回滚失败四结局明确、不显示成功

## 4. 平台验证

- [x] Windows 自动化测试通过
- [ ] Windows 真实系统写入（DNS/代理/Hosts/UAC/IPC/netopt）—— **NOT RUN**
- [ ] macOS 全量实机（DNS/多服务代理/VPN/Hosts/Helper/IPC/提权/回滚）—— **NOT RUN**
- [ ] macOS Gatekeeper / 公证验证 —— **NOT CONFIGURED**

## 5. CI/CD

- [x] 工作流默认最小权限
- [x] 构建与发布分离（build 只读、publish 单独写）
- [x] 发布流水线包含 cargo test/clippy、npm ci/check/test/test:ui、Python 测试
- [x] 跨平台矩阵（Win NSIS+MSI / mac aarch64 / mac x86_64）
- [x] SBOM（CycloneDX）+ cargo 依赖清单 + build-env
- [x] Release SHA256 校验文件
- [ ] 真实 CI 端到端运行（**NOT RUN**；仅静态校验）

## 6. 版本与产物

- [x] 版本一致：package.json / package-lock.json / Cargo.toml / Cargo.lock / tauri.conf.json 均为 0.0.7
- [x] 依赖锁定、可复现安装（npm ci --dry-run 通过）
- [ ] 产物体积/SHA256 已在真实构建中生成（**待 CI 真实构建**）

## 7. 发布决策

| 场景 | 结论 |
| --- | --- |
| Windows 内部测试分发 | **可以**（自动化通过；建议在测试机补真实写入验证） |
| Windows 公开正式发布 | **有条件**（需补真实系统写入验证 + cargo audit） |
| macOS 公开正式发布 | **阻断**（无签名/公证 + 无实机验证） |

### 发布前必须完成（阻断项）
1. 配置 Apple Developer ID 证书与公证凭据，验证 Gatekeeper/`spctl --assess`。
2. macOS 全量真机验证（DNS/代理/Helper/netopt/提权/回滚）。
3. 在受控测试机完成真实系统写入与回滚的破坏性验证。
4. 运行 `cargo audit` 并评估结果。
5. 在受控 tag 上运行一次真实 GitHub Actions 端到端发布（不对外公开前保持 draft）。

## 8. 授权

- 未经明确授权：**不得 git push、不得创建 GitHub Release、不得发布正式安装包**。当前所有改动仅本地提交，工作树干净。

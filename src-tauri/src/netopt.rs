//! 网络优化（内嵌 netopt）
//!
//! netopt 是一套跨平台的网络配置巡检 / 优化工具（Python 3.8+，零第三方依赖），
//! 从一开始就是按"被软件集成"设计的：
//!   · stdout 只输出 JSON，日志走 stderr；
//!   · 默认只读，变更必须显式 `--commit`；
//!   · 退出码有语义（0 正常 / 10 告警 / 20 故障 / 30 需管理员 / 40 不支持）；
//!   · 后端只产出 argv 计划，执行放在核心层 —— 界面可以先展示计划再决定执行。
//!
//! 集成方式：**整包嵌进可执行文件**（`include_str!`），Python 源码经 stdin 交给
//! 固定的引导程序在内存中加载，不释放也不执行载荷指定的脚本路径。
//!
//! 安全边界（与 `task_runner` 的既有约定一致）：
//!   · 子进程只按任务名分派到固定函数表；
//!   · 提权载荷只允许业务字段，解释器与脚本来自固定代码；
//!   · 提权解释器必须位于系统/管理员所有的标准目录，忽略 `SUNET_PYTHON`；
//!   · 所有外部命令走 argv 数组，不经过 shell。

use crate::error::{AppError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

/// 巡检超时：DNS / IPv6 探测单项就有 1.5 秒级的等待，留足余量
pub const AUDIT_TIMEOUT: Duration = Duration::from_secs(60);
/// 执行超时：一次要改 DNS / 前缀 / 防火墙，比纯巡检慢
pub const APPLY_TIMEOUT: Duration = Duration::from_secs(120);

/// netopt 的子系统顺序（与 `netopt_core.SECTION_ORDER` 一致）
pub const SECTION_IDS: &[&str] = &["dns", "ipv6", "proxy", "firewall", "power"];

/// 内嵌的源码清单：文件名 → 内容
const SCRIPTS: &[(&str, &str)] = &[
    ("netopt.py", include_str!("../resources/netopt/netopt.py")),
    (
        "netopt_core.py",
        include_str!("../resources/netopt/netopt_core.py"),
    ),
    (
        "backend_macos.py",
        include_str!("../resources/netopt/backend_macos.py"),
    ),
    (
        "backend_linux.py",
        include_str!("../resources/netopt/backend_linux.py"),
    ),
    (
        "backend_windows.py",
        include_str!("../resources/netopt/backend_windows.py"),
    ),
];

/// 内嵌模块的 SHA-256 清单。脚本在编译期以 `include_str!` 内嵌、运行时只在内存中
/// 加载，正常路径下不存在磁盘脚本可被替换的问题；这里再加一道**内容完整性**校验，
/// 覆盖**全部 5 个模块**（不允许只验入口 `netopt.py` 而放过 backend_*），
/// 一旦二进制被篡改或源码与清单不一致即拒绝运行。
const SCRIPT_MANIFEST: &[(&str, &str)] = &[
    (
        "netopt.py",
        "04bb671458601b952f6f0a246332a5a676f3aed85940f45877ca02c7de283359",
    ),
    (
        "netopt_core.py",
        "590c844b44748dea9767d968fbc50df108460e1b39e060df2d1fe3e769079a11",
    ),
    (
        "backend_macos.py",
        "415be7fb6f4be46523bb3ec9cdd3a78ce4001bbd63bdd18381a002b7f1317b76",
    ),
    (
        "backend_linux.py",
        "1e1e87c1f2932e18522beb89f298587d0d501065472db3ad2f54b58067b9ede8",
    ),
    (
        "backend_windows.py",
        "7bc9e587c6f414003681362494add63db151e161380bef90ddc68561471c9892",
    ),
];

/// 校验全部内嵌模块与清单一致（审计项：全模块可信性验证）。
pub fn ensure_scripts() -> Result<()> {
    for (name, _expected) in SCRIPT_MANIFEST {
        let Some((_, source)) = SCRIPTS.iter().find(|(n, _)| n == name) else {
            return Err(AppError::coded(crate::error::E7001)
                .with_detail(format!("内嵌 netopt 模块缺失：{name}")));
        };
        if !validate_script(name, source) {
            return Err(AppError::coded(crate::error::E7001)
                .with_detail(format!("内嵌 netopt 模块完整性校验失败：{name}")));
        }
    }
    Ok(())
}

/// 单个模块的完整性校验（名称 + 内容哈希）
fn validate_script(name: &str, source: &str) -> bool {
    match SCRIPT_MANIFEST.iter().find(|(n, _)| *n == name) {
        Some((_, expected)) => &sha256_hex(source.as_bytes()) == expected,
        None => false,
    }
}

/// 手写 SHA-256：零依赖实现，避免为一个哈希改动 Cargo.lock、扩大供应链面。
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = String::with_capacity(64);
    for x in h {
        out.push_str(&format!("{x:08x}"));
    }
    out
}

// ---------------------------------------------------------------------------
// 解释器定位
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrustMode {
    /// 普通巡检可以沿用用户自己安装的 Python。
    Audit,
    /// 提权执行只允许系统/管理员所有的标准 Python 安装。
    Elevated,
}

/// 家目录：netopt 的基线快照放在 `~/Library/Application Support/netopt/`，
/// 提权身份下 `HOME` 可能是 `/var/root`，必须显式传调用者那一份，
/// 否则"预览看到的快照"和"提权写入的快照"会分居两处，回滚找不到。
pub fn user_home() -> Option<String> {
    #[cfg(target_os = "windows")]
    let key = "USERPROFILE";
    #[cfg(not(target_os = "windows"))]
    let key = "HOME";
    std::env::var(key).ok().filter(|s| !s.trim().is_empty())
}

/// 候选解释器（绝对路径优先：GUI 进程与提权子进程的 PATH 都很窄，裸命令常常找不到）
#[cfg(target_os = "macos")]
const PYTHON_CANDIDATES: &[&str] = &[
    "/opt/homebrew/bin/python3",
    "/usr/local/bin/python3",
    // CLT 里的真实解释器。优先于 /usr/bin/python3：后者是 shim，
    // 命令行工具没装时会弹系统安装框，不该在探测阶段弹
    "/Library/Developer/CommandLineTools/usr/bin/python3",
    "/Applications/Xcode.app/Contents/Developer/usr/bin/python3",
    "/usr/bin/python3",
    "python3",
];

// py.exe 在 C:\Windows，提权子进程的 PATH 里也一定找得到；python / python3
// 可能只是 WindowsApps 的应用执行别名（未安装 Python 时会拉起商店），排后面
#[cfg(target_os = "windows")]
const PYTHON_CANDIDATES: &[&str] = &["py", "python", "python3"];

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const PYTHON_CANDIDATES: &[&str] = &["python3", "python"];

/// 找可用的 Python 3 解释器
pub fn find_python() -> Option<String> {
    find_python_for(TrustMode::Audit)
}

fn find_python_for(mode: TrustMode) -> Option<String> {
    if mode == TrustMode::Audit {
        if let Ok(custom) = std::env::var("SUNET_PYTHON") {
            let custom = custom.trim();
            if !custom.is_empty() && probe_python(custom) {
                return Some(custom.to_string());
            }
        }
    }
    let candidates: Vec<String> = if mode == TrustMode::Elevated {
        elevated_python_candidates()
    } else {
        PYTHON_CANDIDATES.iter().map(|s| (*s).to_string()).collect()
    };
    for candidate in candidates {
        // 绝对路径先看文件在不在：`-V` 在不存在的路径上只会报错，但在 macOS 的
        // `/usr/bin/python3` shim 上会拉起安装提示，所以能静态排除的先排除
        if candidate.starts_with('/') && !Path::new(&candidate).exists() {
            continue;
        }
        if mode == TrustMode::Elevated && !is_trusted_elevated_python(&candidate) {
            continue;
        }
        if probe_python(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn elevated_python_candidates() -> Vec<String> {
    [
        "/Library/Developer/CommandLineTools/usr/bin/python3",
        "/Applications/Xcode.app/Contents/Developer/usr/bin/python3",
        "/usr/local/bin/python3",
        "/opt/homebrew/bin/python3",
        "/usr/bin/python3",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect()
}

#[cfg(target_os = "windows")]
fn elevated_python_candidates() -> Vec<String> {
    use std::os::windows::fs::MetadataExt;
    use std::path::PathBuf;

    let mut out = Vec::new();
    let mut roots = Vec::new();
    if let Ok(root) = std::env::var("ProgramFiles") {
        roots.push(PathBuf::from(root));
    }
    if let Ok(root) = std::env::var("ProgramFiles(x86)") {
        roots.push(PathBuf::from(root));
    }
    if let Ok(root) = std::env::var("SystemRoot") {
        roots.push(PathBuf::from(root).join("Program Files"));
    }
    for root in roots.into_iter().map(|p| p.canonicalize().unwrap_or(p)) {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !name.starts_with("python") {
                continue;
            }
            let exe = entry.path().join("python.exe");
            let Ok(meta) = exe.metadata() else { continue };
            // FILE_ATTRIBUTE_REPARSE_POINT：链接到用户目录的解释器不允许提权执行。
            if meta.file_attributes() & 0x400 != 0 {
                continue;
            }
            out.push(exe.to_string_lossy().to_string());
        }
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn elevated_python_candidates() -> Vec<String> {
    vec!["/usr/bin/python3".into()]
}

#[cfg(target_os = "windows")]
const TRUSTED_PYTHON_SIDS: &[&str] = &[
    "S-1-5-18",                                                       // NT AUTHORITY\SYSTEM
    "S-1-5-32-544",                                                   // BUILTIN\Administrators
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464", // TrustedInstaller
];

fn is_trusted_elevated_python(bin: &str) -> bool {
    // 候选路径本身也必须是普通文件；macOS 上不接受任何符号链接，
    // 即使它当前指向 root 文件（链接可在后续被替换成用户可写目标）。
    let Ok(candidate) = std::fs::symlink_metadata(bin) else {
        return false;
    };
    if !candidate.is_file() {
        return false;
    }
    #[cfg(target_os = "macos")]
    if candidate.file_type().is_symlink() {
        return false;
    }
    let Ok(path) = Path::new(bin).canonicalize() else {
        return false;
    };
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::MetadataExt;
        let Ok(meta) = path.metadata() else {
            return false;
        };
        // 属性带重解析点（符号链接/挂载点）一律拒绝
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
        // 仅信任系统级主体拥有的解释器：用户可写目录里的「python.exe」即使
        // 名字正常也拒绝（审计项：Windows 提权解释器信任链缺属主校验）
        match crate::os::fs_security::file_owner_sid(&path) {
            Some(sid) => TRUSTED_PYTHON_SIDS
                .iter()
                .any(|trusted| sid.eq_ignore_ascii_case(trusted)),
            None => false,
        }
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::MetadataExt;
        let Ok(meta) = path.metadata() else {
            return false;
        };
        meta.uid() == 0 && meta.mode() & 0o022 == 0
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        path == Path::new("/usr/bin/python3")
    }
}

fn probe_python(bin: &str) -> bool {
    let mut cmd = std::process::Command::new(bin);
    cmd.arg("-V");
    match run_capture(cmd, None, Duration::from_secs(5)) {
        Ok((0, out, _)) => out.trim().starts_with("Python 3"),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// 调用
// ---------------------------------------------------------------------------

/// 提权 IPC 只接受业务字段；解释器和源码都不来自载荷。
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct ElevatedRequest {
    #[serde(default)]
    pub only: Option<String>,
    #[serde(default)]
    pub home: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    #[serde(default)]
    pub plan_fingerprint: Option<String>,
}

/// 固定引导程序：从 stdin 读取内嵌源码，在内存中建立模块后执行 CLI。
/// 不读取任何由 IPC 指定的 Python 文件。
const PYTHON_BOOTSTRAP: &str = r#"
import json, sys, types
bundle = json.load(sys.stdin)
modules = {}
for name, source in bundle["sources"].items():
    module = types.ModuleType(name[:-3])
    module.__file__ = "<su-net-embedded:" + name + ">"
    modules[name] = (module, source)
sys.modules.update({name[:-3]: module for name, (module, _) in modules.items()})
for name in ("netopt_core.py", "backend_macos.py", "backend_linux.py", "backend_windows.py"):
    module, source = modules[name]
    exec(compile(source, module.__file__, "exec"), module.__dict__)
sys.argv = ["netopt.py"] + bundle["args"]
module, source = modules["netopt.py"]
exec(compile(source, module.__file__, "exec"),
     {"__name__": "__main__", "__file__": module.__file__})
"#;

/// 校验提权载荷里的 home：必须是绝对目录、非符号链接、属主与运行身份一致。
/// Windows 上提权 worker 与用户同身份，USERPROFILE 由系统给出，只接受一致值；
/// macOS 上 helper 是 root，HOME 必须是用户家目录且不能是 root 拥有，
/// 否则拒绝（审计项：netopt home 注入，防止把 root 的 HOME/快照目录写穿到别处）。
fn sanitize_home(home: Option<String>) -> Result<Option<String>> {
    let Some(raw) = home else {
        return Ok(None);
    };
    let path = Path::new(&raw);
    if !path.is_absolute() {
        return Err(AppError::coded(crate::error::E1004).with_detail("home 必须是绝对路径"));
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(AppError::coded(crate::error::E1004).with_detail("home 不能是符号链接"));
        }
    }
    let canon = path.canonicalize().map_err(|e| {
        AppError::coded(crate::error::E1004).with_detail(format!("home 无法解析：{e}"))
    })?;
    if !canon.is_dir() {
        return Err(AppError::coded(crate::error::E1004).with_detail("home 不是目录"));
    }
    #[cfg(target_os = "windows")]
    {
        // 两边都先 canonicalize 再比较：Windows 的 canonicalize 会加 `\\?\` 前缀，
        // 直接与 USERPROFILE 原文比对会误判。
        let real = std::env::var("USERPROFILE").unwrap_or_default();
        let real_canon = std::fs::canonicalize(&real).ok();
        if real_canon.as_deref() != Some(canon.as_path()) {
            return Err(AppError::coded(crate::error::E1004)
                .with_detail("home 与当前用户目录不一致，已拒绝"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::MetadataExt;
        let Ok(meta) = std::fs::metadata(&canon) else {
            return Err(AppError::coded(crate::error::E1004).with_detail("home 元数据读取失败"));
        };
        if meta.uid() == 0 {
            return Err(
                AppError::coded(crate::error::E1004).with_detail("home 不能是 root 拥有的目录")
            );
        }
        if !canon.to_string_lossy().starts_with("/Users/") {
            return Err(
                AppError::coded(crate::error::E1004).with_detail("home 不在 /Users 下，已拒绝")
            );
        }
    }
    Ok(Some(raw))
}

/// 一次 netopt 调用的完整参数。脚本永远来自 `SCRIPTS`，不保存可执行路径。
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Invocation {
    pub python: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_fingerprint: Option<String>,
}

impl Invocation {
    /// `only` : `None` = 全部子系统；`Some("dns,ipv6")` = 只处理这些
    pub fn new(only: Option<String>) -> Result<Self> {
        Self::with_mode(only, TrustMode::Audit, None, user_home())
    }

    /// 提权侧重新选择可信解释器，不能沿用父进程载荷里的路径。
    pub fn elevated(only: Option<String>) -> Result<Self> {
        Self::with_mode(only, TrustMode::Elevated, None, user_home())
    }

    /// 父进程确认过的计划指纹；普通执行与提权执行都必须携带。
    pub fn with_plan(only: Option<String>, plan_fingerprint: String) -> Result<Self> {
        if !is_plan_fingerprint(&plan_fingerprint) {
            return Err(AppError::coded(crate::error::E4002).with_detail("非法 plan_fingerprint"));
        }
        Self::with_mode(only, TrustMode::Audit, Some(plan_fingerprint), user_home())
    }

    fn with_mode(
        only: Option<String>,
        mode: TrustMode,
        plan_fingerprint: Option<String>,
        home: Option<String>,
    ) -> Result<Self> {
        let python = find_python_for(mode).ok_or_else(|| {
            let detail = match mode {
                TrustMode::Audit => "未找到 Python 3 解释器".to_string(),
                TrustMode::Elevated => "未找到系统/管理员所有的 Python 3 解释器".to_string(),
            };
            AppError::coded(crate::error::E7001).with_detail(detail)
        })?;
        Ok(Self {
            python,
            only: normalize_only(only)?,
            home,
            plan_fingerprint,
        })
    }

    /// 从提权载荷还原。未知字段（包括 python/script）一律拒绝。
    pub fn from_payload(data: &Value, elevated: bool) -> Result<Self> {
        let request: ElevatedRequest = serde_json::from_value(data.clone()).map_err(|e| {
            AppError::coded(crate::error::E1004).with_detail(format!("非法 netopt 提权载荷：{e}"))
        })?;
        if request
            .plan_fingerprint
            .as_deref()
            .is_some_and(|s| !is_plan_fingerprint(s))
        {
            return Err(AppError::coded(crate::error::E1004).with_detail("非法 plan_fingerprint"));
        }
        let mode = if elevated {
            TrustMode::Elevated
        } else {
            TrustMode::Audit
        };
        let home = sanitize_home(request.home)?;
        Self::with_mode(request.only, mode, request.plan_fingerprint, home)
    }

    fn command(&self) -> std::process::Command {
        let mut cmd = std::process::Command::new(&self.python);
        // 隔离模式忽略 PYTHONPATH/PYTHONHOME、用户 site 和当前目录，防止提权时导入被劫持。
        cmd.arg("-I").arg("-c").arg(PYTHON_BOOTSTRAP);
        // 统一 UTF-8：Windows 上 Python 默认按控制台代码页写管道，中文会变乱码
        cmd.env("PYTHONIOENCODING", "utf-8").env("PYTHONUTF8", "1");
        if let Some(home) = self.home.as_deref() {
            cmd.env("HOME", home).env("USERPROFILE", home);
        }
        cmd
    }

    fn bundle(&self, sub: &str, commit: bool, to: Option<&str>) -> Result<Vec<u8>> {
        // 执行前先校验全部内嵌模块完整性（覆盖 5 个模块，不只入口脚本）
        ensure_scripts()?;
        let mut args = vec!["--json".to_string(), sub.to_string()];
        if let Some(only) = self.only.as_deref() {
            args.push("--only".to_string());
            args.push(only.to_string());
        }
        if commit {
            args.push("--commit".to_string());
        }
        if sub == "apply" {
            if let Some(fingerprint) = self.plan_fingerprint.as_deref() {
                args.push("--expect-plan".to_string());
                args.push(fingerprint.to_string());
            }
        }
        if let Some(to) = to {
            args.push("--to".to_string());
            args.push(to.to_string());
        }
        let sources: serde_json::Map<String, Value> = SCRIPTS
            .iter()
            .map(|(name, source)| ((*name).to_string(), Value::String((*source).to_string())))
            .collect();
        serde_json::to_vec(&serde_json::json!({ "sources": sources, "args": args }))
            .map_err(|e| AppError::internal(format!("编码 netopt 内嵌源码失败：{e}")))
    }

    /// 只读巡检：`audit`
    pub fn audit(&self) -> Result<Value> {
        self.exec("audit", false, AUDIT_TIMEOUT)
    }

    /// 预览修复计划：`apply`（不带 `--commit`，不改动任何配置）
    pub fn preview(&self) -> Result<Value> {
        self.exec("apply", false, AUDIT_TIMEOUT)
    }

    /// 真正执行：`apply --commit`（提权子进程里调用）
    pub fn commit(&self) -> Result<Value> {
        let fingerprint = self.plan_fingerprint.as_deref().ok_or_else(|| {
            AppError::coded(crate::error::E4002)
                .with_detail("执行 netopt 计划缺少 plan_fingerprint")
        })?;
        if !is_plan_fingerprint(fingerprint) {
            return Err(AppError::coded(crate::error::E4002).with_detail("非法 plan_fingerprint"));
        }
        self.exec("apply", true, APPLY_TIMEOUT)
    }

    /// 回滚：`rollback --to <latest|baseline> --commit`
    pub fn rollback(&self, to: &str) -> Result<Value> {
        let to = if to == "baseline" {
            "baseline"
        } else {
            "latest"
        };
        let input = self.bundle("rollback", true, Some(to))?;
        finish(self.command(), &input, APPLY_TIMEOUT)
    }

    fn exec(&self, sub: &str, commit: bool, timeout: Duration) -> Result<Value> {
        let input = self.bundle(sub, commit, None)?;
        finish(self.command(), &input, timeout)
    }
}

fn is_plan_fingerprint(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn normalize_only(only: Option<String>) -> Result<Option<String>> {
    let Some(raw) = only else { return Ok(None) };
    let mut picked: Vec<&str> = Vec::new();
    for item in raw.split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let hit = SECTION_IDS.iter().find(|s| **s == item).ok_or_else(|| {
            AppError::coded(crate::error::E4002).with_detail(format!("未知子系统：{item}"))
        })?;
        if !picked.contains(hit) {
            picked.push(hit);
        }
    }
    Ok(if picked.is_empty() {
        None
    } else {
        Some(picked.join(","))
    })
}

/// 跑一次并解析 stdout 的 JSON。
///
/// netopt 在"有告警 / 有故障"时退出码非 0，但 **stdout 仍是完整 JSON** ——
/// 所以这里不按退出码判失败，只在解析不出来时才报错。
fn finish(cmd: std::process::Command, input: &[u8], timeout: Duration) -> Result<Value> {
    let (code, out, err) = run_capture(cmd, Some(input), timeout)
        .map_err(|e| AppError::internal(format!("执行 netopt 失败：{e}")))?;
    let text = out.trim();
    if text.is_empty() {
        return Err(AppError::internal(format!(
            "netopt 没有输出（退出码 {code}）：{}",
            first_line(&err)
        )));
    }
    serde_json::from_str::<Value>(text)
        .map_err(|e| AppError::internal(format!("netopt 输出不是合法 JSON（退出码 {code}）：{e}")))
}

fn first_line(s: &str) -> String {
    s.trim().lines().next().unwrap_or("").to_string()
}

/// 带超时地执行，返回 (退出码, stdout, stderr)。
///
/// 必须先起读者线程再等：输出超过管道缓冲（Windows 约 4KB / POSIX 64KB）时，
/// 父进程还在 `wait` 而子进程阻塞在 `write` 上 —— 直接死锁。
fn run_capture(
    mut cmd: std::process::Command,
    input: Option<&[u8]>,
    timeout: Duration,
) -> Result<(i32, String, String)> {
    use std::io::{Read, Write};

    if input.is_some() {
        cmd.stdin(std::process::Stdio::piped());
    } else {
        cmd.stdin(std::process::Stdio::null());
    }
    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        // 提权子进程 / 父进程都不该因为拉起 python 闪一个黑框
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| {
        AppError::internal(format!(
            "无法启动 {}：{e}",
            cmd.get_program().to_string_lossy()
        ))
    })?;
    let mut stdin = child.stdin.take();
    let mut out_pipe = child
        .stdout
        .take()
        .ok_or_else(|| AppError::internal("无法读取 netopt 的输出管道"))?;
    let mut err_pipe = child
        .stderr
        .take()
        .ok_or_else(|| AppError::internal("无法读取 netopt 的错误管道"))?;

    let (out_buf, err_buf, status, timed_out) = std::thread::scope(|scope| {
        let h_in = input.map(|bytes| {
            let mut pipe = stdin.take().expect("piped stdin");
            scope.spawn(move || {
                let _ = pipe.write_all(bytes);
                // 写完即关闭，让 Python 的 json.load 收到 EOF。
            })
        });
        let h_out = scope.spawn(move || {
            let mut buf = Vec::new();
            let _ = out_pipe.read_to_end(&mut buf);
            buf
        });
        let h_err = scope.spawn(move || {
            let mut buf = Vec::new();
            let _ = err_pipe.read_to_end(&mut buf);
            buf
        });
        let deadline = std::time::Instant::now() + timeout;
        let mut timed_out = false;
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break Some(s),
                Ok(None) => {
                    if std::time::Instant::now() >= deadline {
                        timed_out = true;
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
                Err(e) => {
                    log::warn!(target: "netopt", "等待子进程失败：{e}");
                    let _ = child.kill();
                    break None;
                }
            }
        };
        if let Some(h_in) = h_in {
            let _ = h_in.join();
        }
        (
            h_out.join().unwrap_or_default(),
            h_err.join().unwrap_or_default(),
            status,
            timed_out,
        )
    });

    if timed_out {
        return Err(AppError::internal(format!(
            "netopt 超过 {} 秒未完成，已中断",
            timeout.as_secs()
        )));
    }
    let code = status.and_then(|s| s.code()).unwrap_or(-1);
    Ok((
        code,
        String::from_utf8_lossy(&out_buf).to_string(),
        String::from_utf8_lossy(&err_buf).to_string(),
    ))
}

// ---------------------------------------------------------------------------
// 输出模型（给前端）
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Finding {
    pub code: String,
    pub level: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct PlanItem {
    pub desc: String,
    #[serde(default)]
    pub argv: Vec<String>,
    #[serde(default)]
    pub needs_admin: bool,
    #[serde(default)]
    pub restorable: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Section {
    pub id: String,
    pub title: String,
    pub supported: bool,
    pub status: String,
    #[serde(default)]
    pub findings: Vec<Finding>,
    #[serde(default)]
    pub plan: Vec<PlanItem>,
    #[serde(default)]
    pub unsupported_reason: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default)]
pub struct Summary {
    #[serde(default)]
    pub ok: u32,
    #[serde(default)]
    pub warn: u32,
    #[serde(default)]
    pub fail: u32,
    #[serde(default)]
    pub unsupported: u32,
}

/// 界面用的巡检结果。
///
/// `available = false` 时 `error` 一定有值（例如"未找到 Python 3"）—— 界面据此
/// 把入口置灰并给出原因，而不是让用户点了没反应。
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct View {
    pub available: bool,
    pub version: String,
    pub generated_at: String,
    pub mode: String,
    pub summary: Summary,
    pub sections: Vec<Section>,
    pub exit_code: i32,
    /// 本次确认计划的规范化 SHA-256；执行时必须原样带回。
    pub plan_fingerprint: String,
    /// 计划中是否存在需要管理员权限的项；false 时走普通权限本地执行。
    pub needs_admin: bool,
    /// 实际使用的解释器（排查"跑的是哪个 python"用）
    pub python: Option<String>,
    pub error: Option<String>,
}

impl View {
    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            available: false,
            error: Some(reason.into()),
            ..Default::default()
        }
    }

    /// 从 netopt 的 JSON 文档构造
    pub fn from_doc(doc: &Value, python: Option<String>) -> Self {
        let parsed: Vec<Section> =
            serde_json::from_value(doc["sections"].clone()).unwrap_or_default();
        // 只保留已知子系统，避免上游多出字段时界面出现无法解释的行
        let sections: Vec<Section> = parsed
            .into_iter()
            .filter(|s| SECTION_IDS.contains(&s.id.as_str()))
            .collect();
        let summary = serde_json::from_value::<Summary>(doc["summary"].clone());
        let summary = summary.unwrap_or_else(|_| Summary {
            ok: sections.iter().filter(|s| s.status == "ok").count() as u32,
            warn: sections.iter().filter(|s| s.status == "warn").count() as u32,
            fail: sections.iter().filter(|s| s.status == "fail").count() as u32,
            unsupported: sections
                .iter()
                .filter(|s| s.status == "unsupported")
                .count() as u32,
        });
        let needs_admin = sections
            .iter()
            .any(|s| s.plan.iter().any(|p| p.needs_admin));
        Self {
            available: true,
            version: doc["version"].as_str().unwrap_or_default().to_string(),
            generated_at: doc["generated_at"].as_str().unwrap_or_default().to_string(),
            mode: doc["mode"].as_str().unwrap_or_default().to_string(),
            summary,
            sections,
            exit_code: doc["exit_code"].as_i64().unwrap_or(0) as i32,
            plan_fingerprint: doc["plan_fingerprint"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            needs_admin,
            python,
            error: doc["error"].as_str().map(|s| s.to_string()),
        }
    }

    /// 待执行的变更条数
    pub fn plan_count(&self) -> usize {
        self.sections.iter().map(|s| s.plan.len()).sum()
    }
}

// ---------------------------------------------------------------------------
// 提权任务侧：把 JSON 文档翻成界面要的步骤
// ---------------------------------------------------------------------------

/// 执行 `apply --commit`（提权子进程内调用）
pub fn apply_elevated(data: &Value) -> crate::ipc::TaskOutput {
    let inv = match Invocation::from_payload(data, true) {
        Ok(v) => v,
        Err(e) => return crate::ipc::TaskOutput::fail(e),
    };
    let doc = match inv.commit() {
        Ok(v) => v,
        Err(e) => return crate::ipc::TaskOutput::fail(e),
    };
    apply_document(&doc)
}

/// 把一次 apply 的真实动作记录翻译成事务报告；普通权限本地执行也走这里。
pub fn apply_document(doc: &Value) -> crate::ipc::TaskOutput {
    if let Some(error) = doc["error"].as_str() {
        let code = if error == "plan_changed" {
            crate::error::E4005
        } else if error == "missing_plan_fingerprint" {
            crate::error::E4002
        } else {
            crate::error::E4003
        };
        let mut out =
            crate::ipc::TaskOutput::fail(AppError::coded(code).with_detail(error.to_string()));
        out.extra = doc.clone();
        return out;
    }
    let actions = doc["actions"].as_array().cloned().unwrap_or_default();
    let mut out = crate::ipc::TaskOutput {
        ok: true,
        ..crate::ipc::TaskOutput::ok()
    };
    let mut failed = 0usize;
    let mut rollback_attempted = false;
    let mut rollback_incomplete = false;
    for a in &actions {
        let result = a["result"].as_str().unwrap_or("unknown");
        let desc = a["desc"].as_str().unwrap_or("未命名操作");
        let applied = matches!(result, "applied" | "planned" | "rolled_back");
        // netopt 的 applied / rolled_back 都来自命令退出码；回读复检结果仍在 extra 中。
        let verified = matches!(result, "applied" | "rolled_back");
        if !applied {
            failed += 1;
        }
        if a["phase"].as_str() == Some("rollback") {
            rollback_attempted = true;
            if !matches!(result, "rolled_back") {
                rollback_incomplete = true;
            }
        }
        let note = match result {
            "applied" if a["restorable"].as_bool() == Some(false) => "（已执行，但无法自动回滚）",
            "applied" => "",
            "planned" => "（预览，未执行）",
            "rolled_back" => "（已恢复）",
            "skipped_need_admin" => "（缺少管理员权限，未执行）",
            "error" => "（执行失败）",
            "rollback_error" => "（回滚失败，需要人工处理）",
            "not_restorable" => "（没有恢复命令，需要人工处理）",
            _ => "（结果未知）",
        };
        out.steps.push(crate::ipc::ApplyStep {
            kind: a["section"].as_str().unwrap_or("netopt").to_string(),
            applied,
            verified,
            message: format!("{desc}{note}"),
        });
    }
    if actions.is_empty() {
        out.steps.push(crate::ipc::ApplyStep {
            kind: "netopt".into(),
            applied: true,
            verified: true,
            message: "网络配置已符合建议，没有需要执行的变更".into(),
        });
    }
    // 全量文档留在 extra 里：父进程要把"执行后的真实状态"交给界面复现
    out.extra = doc.clone();
    out.rolled_back = rollback_attempted && !rollback_incomplete;
    out.recovery_required = rollback_incomplete;
    out.ok = failed == 0;
    if !out.ok {
        out.error = Some(
            AppError::coded(crate::error::E4003)
                .with_detail(format!("{failed} 项操作未能完成，详见步骤")),
        );
    }
    out
}

/// 回滚到最近一次 / 首次执行前的快照（提权子进程内调用）
pub fn rollback_elevated(data: &Value) -> crate::ipc::TaskOutput {
    let to = data["to"].as_str().unwrap_or("latest");
    let inv = match Invocation::from_payload(data, true) {
        Ok(v) => v,
        Err(e) => return crate::ipc::TaskOutput::fail(e),
    };
    let doc = match inv.rollback(to) {
        Ok(v) => v,
        Err(e) => return crate::ipc::TaskOutput::fail(e),
    };
    let mut out = crate::ipc::TaskOutput::ok();
    let actions = doc["actions"].as_array().cloned().unwrap_or_default();
    let mut failed = 0usize;
    let mut recovery_required = false;
    for a in &actions {
        let result = a["result"].as_str().unwrap_or("unknown");
        let applied = matches!(result, "applied" | "planned" | "rolled_back");
        if !applied {
            failed += 1;
        }
        if matches!(result, "rollback_error" | "not_restorable") {
            recovery_required = true;
        }
        out.steps.push(crate::ipc::ApplyStep {
            kind: "netopt".into(),
            applied,
            verified: result == "applied",
            message: format!(
                "{}{}",
                a["desc"].as_str().unwrap_or("回滚"),
                if applied { "" } else { "（失败）" }
            ),
        });
    }
    if actions.is_empty() {
        // 空回滚计划绝不能被当成「回滚成功」：没有可执行回退项时无法确认已恢复，
        // 必须按失败上报（§三.4）。
        out.steps.push(crate::ipc::ApplyStep {
            kind: "netopt".into(),
            applied: false,
            verified: false,
            message: "回滚计划为空（没有可执行的回退项），无法确认已恢复".into(),
        });
        out.ok = false;
        out.error = Some(
            AppError::coded(crate::error::E4003).with_detail("回滚计划为空，无法确认系统已恢复"),
        );
    }
    if doc["error"].is_string() {
        out.ok = false;
        out.error = Some(
            AppError::coded(crate::error::E4003)
                .with_detail(doc["error"].as_str().unwrap_or("回滚失败")),
        );
    } else if failed > 0 {
        out.ok = false;
        out.error = Some(
            AppError::coded(crate::error::E4003).with_detail(format!("{failed} 项回滚未能完成")),
        );
    }
    out.extra = doc;
    out.recovery_required = recovery_required;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_is_whitelisted_and_deduped() {
        assert_eq!(
            normalize_only(Some("dns, dns ,ipv6".into())).unwrap(),
            Some("dns,ipv6".into())
        );
        assert_eq!(normalize_only(Some(" , ".into())).unwrap(), None);
        assert!(normalize_only(Some("nope".into())).is_err());
    }

    #[test]
    fn elevated_payload_rejects_executable_paths_and_unknown_fields() {
        let bad = serde_json::json!({
            "python": "C:\\evil\\python.exe",
            "script": "C:\\evil\\netopt\\netopt.py",
            "only": "dns"
        });
        assert!(Invocation::from_payload(&bad, true).is_err());

        let unknown = serde_json::json!({ "only": "dns", "extra": true });
        assert!(Invocation::from_payload(&unknown, true).is_err());

        let good = serde_json::json!({ "only": "dns", "home": "C:\\Users\\me" });
        let parsed: ElevatedRequest = serde_json::from_value(good).unwrap();
        assert_eq!(parsed.only.as_deref(), Some("dns"));
        assert!(parsed.home.is_some());
        assert!(parsed.plan_fingerprint.is_none());
    }

    #[test]
    fn commit_requires_a_plan_fingerprint_before_launching_python() {
        let inv = Invocation {
            python: "must-not-run".into(),
            only: None,
            home: None,
            plan_fingerprint: None,
        };
        let err = inv.commit().unwrap_err();
        assert_eq!(err.code, "E4002");
        assert!(err.to_string().contains("plan_fingerprint"));
    }

    #[test]
    fn bundle_uses_embedded_sources_and_never_a_script_path() {
        let inv = Invocation {
            python: "python3".into(),
            only: Some("dns".into()),
            home: None,
            plan_fingerprint: Some("a".repeat(64)),
        };
        let bytes = inv.bundle("apply", true, None).unwrap();
        let bundle: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(bundle["sources"].as_object().unwrap().len(), 5);
        assert!(bundle.get("script").is_none());
        assert_eq!(
            bundle["args"],
            serde_json::json!([
                "--json",
                "apply",
                "--only",
                "dns",
                "--commit",
                "--expect-plan",
                "a".repeat(64)
            ])
        );
    }

    #[test]
    fn plan_fingerprint_must_be_sha256_hex() {
        assert!(is_plan_fingerprint(&"A".repeat(64)));
        assert!(!is_plan_fingerprint("abc"));
        assert!(!is_plan_fingerprint(&"g".repeat(64)));
    }

    #[test]
    fn view_is_built_from_document() {
        let doc = serde_json::json!({
            "version": "1.0.0",
            "generated_at": "2026-11-01T14:50:12+08:00",
            "mode": "audit",
            "exit_code": 10,
            "plan_fingerprint": "a".repeat(64),
            "summary": { "ok": 3, "warn": 1, "fail": 0, "unsupported": 1 },
            "sections": [
                { "id": "dns", "title": "DNS 解析器", "supported": true, "status": "warn",
                  "findings": [{ "code": "dns.single", "level": "warn", "message": "只有一台解析器" }],
                  "plan": [{ "desc": "设置 DNS", "argv": ["networksetup"], "needs_admin": true, "restorable": true }] },
                { "id": "unknown", "title": "未知", "supported": true, "status": "ok" }
            ]
        });
        let v = View::from_doc(&doc, Some("/usr/bin/python3".into()));
        assert!(v.available);
        assert_eq!(v.sections.len(), 1, "未知子系统要被过滤掉");
        assert_eq!(v.plan_count(), 1);
        assert_eq!(v.summary.warn, 1);
        assert!(v.needs_admin);
        assert_eq!(v.plan_fingerprint, "a".repeat(64));
        assert_eq!(v.python.as_deref(), Some("/usr/bin/python3"));
    }

    #[test]
    fn apply_document_reports_plan_drift_without_success_steps() {
        let out = apply_document(&serde_json::json!({
            "error": "plan_changed", "exit_code": 1, "actions": []
        }));
        assert!(!out.ok);
        assert!(out.steps.is_empty());
        assert_eq!(out.error.unwrap().code, crate::error::E4005);
    }

    #[test]
    fn apply_document_marks_incomplete_rollback_for_recovery() {
        let out = apply_document(&serde_json::json!({
            "actions": [
                { "section": "dns", "desc": "修改 DNS", "result": "applied", "restorable": true },
                { "section": "dns", "desc": "回滚：修改 DNS", "phase": "rollback",
                  "result": "rollback_error", "restorable": true },
                { "section": "proxy", "desc": "无法恢复", "phase": "rollback",
                  "result": "not_restorable", "restorable": false }
            ]
        }));
        assert!(!out.ok);
        assert!(!out.rolled_back);
        assert!(out.recovery_required);
        assert_eq!(out.steps.len(), 3);
    }

    #[test]
    fn unavailable_view_carries_reason() {
        let v = View::unavailable("未找到 Python 3");
        assert!(!v.available);
        assert_eq!(v.error.as_deref(), Some("未找到 Python 3"));
    }

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn embedded_manifest_covers_all_modules_and_matches_sources() {
        // 清单必须覆盖全部 5 个内嵌模块，且每个哈希与源一致
        assert_eq!(SCRIPT_MANIFEST.len(), SCRIPTS.len());
        for (name, expected) in SCRIPT_MANIFEST {
            let (_, source) = SCRIPTS
                .iter()
                .find(|(n, _)| n == name)
                .unwrap_or_else(|| panic!("清单模块 {name} 不在 SCRIPTS"));
            assert_eq!(
                &sha256_hex(source.as_bytes()),
                expected,
                "模块 {name} 的内容与清单哈希不一致"
            );
        }
    }

    #[test]
    fn validate_script_detects_tampering() {
        let (_, source) = SCRIPTS.iter().find(|(n, _)| *n == "netopt.py").unwrap();
        assert!(validate_script("netopt.py", source));
        assert!(!validate_script("netopt.py", "tampered"));
        assert!(!validate_script("unknown.py", ""));
    }

    #[test]
    fn ensure_scripts_passes_for_embedded_sources() {
        assert!(ensure_scripts().is_ok());
    }

    #[test]
    fn sanitize_home_rejects_relative_and_foreign_paths() {
        assert!(sanitize_home(Some("relative/path".into())).is_err());
        assert!(sanitize_home(None).unwrap().is_none());
        #[cfg(target_os = "windows")]
        {
            let real = std::env::var("USERPROFILE").unwrap_or_default();
            if !real.is_empty() {
                assert!(sanitize_home(Some(real)).is_ok());
            }
            assert!(sanitize_home(Some("C:\\Windows\\System32".into())).is_err());
        }
    }
}

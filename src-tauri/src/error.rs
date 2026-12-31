//! 错误码与用户文案（设计方案 §14.3）
//!
//! 三段原则：
//! 1. 能降级的降级，不要中断事务（典型 E3004）
//! 2. 不能假装的绝不假装（E2004 / E4003 必须报失败）
//! 3. 区分「权限不足」与「功能被占用」（E1xxx vs E5xxx）

use serde::{Deserialize, Serialize};

pub const E1001: &str = "E1001";
pub const E1002: &str = "E1002";
pub const E1003: &str = "E1003";
pub const E1004: &str = "E1004";
pub const E2001: &str = "E2001";
pub const E2002: &str = "E2002";
pub const E2003: &str = "E2003";
pub const E2004: &str = "E2004";
pub const E3001: &str = "E3001";
pub const E3002: &str = "E3002";
pub const E3003: &str = "E3003";
pub const E3004: &str = "E3004";
pub const E3005: &str = "E3005";
pub const E4001: &str = "E4001";
pub const E4002: &str = "E4002";
pub const E4003: &str = "E4003";
pub const E4004: &str = "E4004";
pub const E4005: &str = "E4005";
pub const E5001: &str = "E5001";
pub const E5002: &str = "E5002";
pub const E5003: &str = "E5003";
pub const E5004: &str = "E5004";
pub const E6001: &str = "E6001";
pub const E6002: &str = "E6002";
pub const E6003: &str = "E6003";
/// 网络优化组件不可用（内嵌 netopt 需要本机有 Python 3）
pub const E7001: &str = "E7001";
/// Clash / Mihomo 远端或本机控制相关错误码（E8xxx）
pub const E8001: &str = "E8001";
pub const E8002: &str = "E8002";
pub const E8003: &str = "E8003";
pub const E8004: &str = "E8004";
pub const E8005: &str = "E8005";
pub const E8006: &str = "E8006";
pub const E8007: &str = "E8007";
pub const E8008: &str = "E8008";
pub const E8009: &str = "E8009";
pub const E9001: &str = "E9001";
pub const E9002: &str = "E9002";
pub const E0000: &str = "E0000";

/// 错误码 → 标准中文文案
pub fn text(code: &str) -> &'static str {
    match code {
        E1001 => "你取消了管理员授权，操作未执行",
        E1002 => "已获得管理员权限但仍被拒绝（可能被组策略或文件 ACL 限制）",
        E1003 => "提权任务超时，已中断",
        E1004 => "提权载荷校验失败，已拒绝执行",
        E2001 => "hosts 文件被占用，写入失败（常见于安全软件）",
        E2002 => "无法识别 hosts 文件编码，为避免破坏已拒绝修改",
        E2003 => "hosts 托管标记损坏（有 BEGIN 无 END 或相反），已停止写入",
        E2004 => "hosts 写入后回读校验不一致",
        E3001 => "前置连通性探测失败，已拒绝开启代理",
        E3002 => "代理写入后协议复检失败，已自动回滚",
        E3003 => "代理设置写入被拒绝（可能需要管理员权限）",
        E3004 => "已通知系统配置变更失败（设置已生效，仅即时性打折）",
        E3005 => "PAC 正在覆盖手动代理，需要明确停用 PAC 后才能启用手动代理",
        E4001 => "网卡不存在或已断开",
        E4002 => "地址格式非法",
        E4003 => "DNS 写入后回读不一致（可能被组策略限制）",
        E4004 => "当前网卡无 IPv6 通路",
        E4005 => "网络优化计划已变化，请重新巡检并确认",
        E5001 => "该组合已被其他程序占用",
        E5002 => "该组合被系统保留",
        E5003 => "全局热键被安全软件拦截",
        E5004 => "快捷键组合无法识别（需要至少一个 Ctrl/Alt/Shift/Win 修饰键，后面跟一个主键）",
        E6001 => "订阅主源与镜像均不可达（已保留本地内容，未清空）",
        E6002 => "订阅内容校验失败",
        E6003 => "订阅条目数超上限",
        E7001 => "网络优化组件不可用（需要本机安装 Python 3）",
        E8001 => "Clash Controller 不可达（请检查 NAS 地址、端口或服务状态）",
        E8002 => "Clash Controller 鉴权失败（Secret 不匹配）",
        E8003 => "本机 Mihomo 内核缺失或校验失败",
        E8004 => "本机 Mihomo 内核启动失败或端口被占用",
        E8005 => "Clash 配置校验失败",
        E8006 => "Clash 订阅拉取或解析失败",
        E8007 => "节点测速超时或不可用",
        E8008 => "TUN 启动失败或路由回读不一致",
        E8009 => "当前 Clash 实例不支持此操作",
        E9001 => "配置文件由更新版本创建，已以只读模式启动",
        E9002 => "配置文件损坏或迁移失败，已以只读模式启动",
        E0000 => "内部错误",
        _ => "内部错误",
    }
}

/// 系统操作错误类别（阶段 3 统一错误模型 §5）。
///
/// 用「类别」承载根因，避免用宽泛字符串把「权限不足 / 不存在 / 读取失败」
/// 混成同一种失败（那正是旧实现把"读不到"当成"自动获取"的根源）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SysErrorKind {
    PermissionDenied,
    NotFound,
    Unsupported,
    ReadFailed,
    WriteFailed,
    VerificationFailed,
    RollbackFailed,
}

impl SysErrorKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            SysErrorKind::PermissionDenied => "PermissionDenied",
            SysErrorKind::NotFound => "NotFound",
            SysErrorKind::Unsupported => "Unsupported",
            SysErrorKind::ReadFailed => "ReadFailed",
            SysErrorKind::WriteFailed => "WriteFailed",
            SysErrorKind::VerificationFailed => "VerificationFailed",
            SysErrorKind::RollbackFailed => "RollbackFailed",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// 系统操作错误类别（非系统操作类错误为 None）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

impl AppError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            detail: None,
            kind: None,
        }
    }

    /// 用标准文案构造
    pub fn coded(code: &str) -> Self {
        Self {
            code: code.to_string(),
            message: text(code).to_string(),
            detail: None,
            kind: None,
        }
    }

    /// 系统操作错误：显式带上类别与子系统错误码，detail 前加 `[类别]` 便于日志/报告检索。
    pub fn sys(kind: SysErrorKind, code: &str, detail: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: text(code).to_string(),
            detail: Some(format!("[{}] {}", kind.as_str(), detail.into())),
            kind: Some(kind.as_str().to_string()),
        }
    }

    /// 从 `std::io::Error` 归类为系统操作错误类别（供平台层统一使用）。
    pub fn io_kind(e: &std::io::Error) -> SysErrorKind {
        use std::io::ErrorKind::*;
        match e.kind() {
            PermissionDenied => SysErrorKind::PermissionDenied,
            NotFound => SysErrorKind::NotFound,
            Unsupported => SysErrorKind::Unsupported,
            _ => SysErrorKind::ReadFailed,
        }
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn internal(detail: impl Into<String>) -> Self {
        Self {
            code: E0000.to_string(),
            message: "内部错误".to_string(),
            detail: Some(detail.into()),
            kind: None,
        }
    }

    /// 提权子进程退出码（设计方案 §1.4.10）
    pub fn exit_code(&self) -> i32 {
        match self.code.as_str() {
            E1004 => 2,
            E1002 => 3,
            E2001 => 4,
            E2004 | E4003 => 5,
            E1003 => 7,
            _ => 6,
        }
    }

    pub fn code_for_exit_code(c: i32) -> &'static str {
        match c {
            0 => "",
            2 => E1004,
            3 => E1002,
            4 => E2001,
            5 => E2004,
            7 => E1003,
            _ => "E0000",
        }
    }
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.detail {
            Some(d) => write!(f, "[{}] {}（{}）", self.code, self.message, d),
            None => write!(f, "[{}] {}", self.code, self.message),
        }
    }
}

impl std::error::Error for AppError {}

impl From<std::io::Error> for AppError {
    fn from(e: std::io::Error) -> Self {
        AppError::internal(e.to_string())
    }
}

impl From<serde_json::Error> for AppError {
    fn from(e: serde_json::Error) -> Self {
        AppError::internal(format!("JSON 解析失败: {e}"))
    }
}

impl From<zip::result::ZipError> for AppError {
    fn from(e: zip::result::ZipError) -> Self {
        AppError::internal(format!("压缩包写入失败: {e}"))
    }
}

impl From<anyhow::Error> for AppError {
    fn from(e: anyhow::Error) -> Self {
        AppError::internal(e.to_string())
    }
}

/// 统一返回类型：前端拿到 { code, message, detail }
pub type Result<T> = std::result::Result<T, AppError>;

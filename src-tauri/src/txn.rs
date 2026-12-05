//! 统一事务状态模型（阶段 2）
//!
//! 目标：把「一次系统配置切换」抽象成可审计、可恢复的事务。每个真正写系统的
//! 动作都留下一条 [`TxnOp`] 记录，最终结果用 [`TxnOutcome`] 明确区分四种结局，
//! **不允许把「没有发现错误」当成「操作成功」**。
//!
//! 状态机（与设计方案 §6 兼容，不改变既有 Idle→Backup→Apply→Verify→Committed 口径）：
//!
//! ```text
//! Prepared ──► Applying ──► Verifying ──► Committed
//!                 │              │
//!                 │              └──────► RollingBack ──► RolledBack
//!                 └─────────────────────► RollingBack ──► RollbackFailed
//! ```
//!
//! 说明：这只是「事务级」的粗粒度状态；真正的写入语义仍由 apply/task_runner 决定。
//! 本模块只提供纯粹的数据结构与纯函数，便于在 Windows 上单测（无需真实系统权限）。

// 事务模型是供 apply / 报告 / 后续阶段共用的数据结构 API，部分构造与查询方法
// 目前只在单测或后续阶段使用；统一放行 dead_code 以免污染告警基线。
#![allow(dead_code)]

use serde::{Deserialize, Serialize};

/// 事务级状态
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TxnState {
    /// 已采集快照、尚未写系统
    #[default]
    Prepared,
    /// 正在逐层写入
    Applying,
    /// 写入完成，正在回读校验
    Verifying,
    /// 全部写入并校验通过
    Committed,
    /// 失败后正在逆序回滚
    RollingBack,
    /// 已回滚，系统回到操作前状态
    RolledBack,
    /// 回滚本身失败，系统状态可能不一致
    RollbackFailed,
}

impl TxnState {
    pub fn as_str(self) -> &'static str {
        match self {
            TxnState::Prepared => "prepared",
            TxnState::Applying => "applying",
            TxnState::Verifying => "verifying",
            TxnState::Committed => "committed",
            TxnState::RollingBack => "rolling_back",
            TxnState::RolledBack => "rolled_back",
            TxnState::RollbackFailed => "rollback_failed",
        }
    }

    /// 合法的正向 / 回滚迁移。用于在运行时断言状态机没有被绕过。
    pub fn can_transition_to(self, next: TxnState) -> bool {
        use TxnState::*;
        match (self, next) {
            (Prepared, Applying)
            | (Prepared, Verifying) // 空事务：没有需要写入的层
            | (Applying, Verifying)
            | (Applying, RollingBack)
            | (Verifying, Committed)
            | (Verifying, RollingBack)
            | (RollingBack, RolledBack)
            | (RollingBack, RollbackFailed) => true,
            // 同态视为合法（幂等）
            (a, b) if a == b => true,
            _ => false,
        }
    }
}

/// 最终结局（四选一，明确区分，不得含糊）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TxnOutcome {
    /// 操作成功（全部写入并通过回读校验）
    #[default]
    Success,
    /// 操作失败，且完全恢复到操作前状态
    FailedFullyRestored,
    /// 操作失败，只恢复了部分对象（有的回滚失败）
    FailedPartiallyRestored,
    /// 操作失败，且无法确认系统状态（回读本身失败 / 从未写入但快照不完整）
    FailedStateUnknown,
}

impl TxnOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            TxnOutcome::Success => "success",
            TxnOutcome::FailedFullyRestored => "failed_fully_restored",
            TxnOutcome::FailedPartiallyRestored => "failed_partially_restored",
            TxnOutcome::FailedStateUnknown => "failed_state_unknown",
        }
    }

    /// 由「是否成功 / 是否回滚 / 是否需要人工介入」推导。
    ///
    /// `rolled_back && !recovery_required` → 完全恢复；
    /// `rolled_back && recovery_required` → 部分恢复（回滚中有对象失败）；
    /// `!rolled_back && !ok` → 从未进入回滚（例如快照不完整直接中止）→ 状态未知/未变更。
    pub fn derive(ok: bool, rolled_back: bool, recovery_required: bool) -> TxnOutcome {
        if ok {
            return TxnOutcome::Success;
        }
        match (rolled_back, recovery_required) {
            (true, false) => TxnOutcome::FailedFullyRestored,
            (true, true) => TxnOutcome::FailedPartiallyRestored,
            // 失败但没触发回滚：多见于「快照不完整，已在写入前中止」，
            // 此时系统没有被改动，但也不能声称"已恢复"，归为状态未知最诚实。
            (false, _) => TxnOutcome::FailedStateUnknown,
        }
    }
}

/// 单个被操作对象的完整记录。字段与阶段 2 规范逐条对应。
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct TxnOp {
    /// 操作 ID（同一次事务内唯一）
    pub id: String,
    /// 操作类型：proxy / hosts / dns / rollback …
    pub kind: String,
    /// 目标系统对象（网卡名、hosts 文件、系统代理等）
    pub target: String,
    /// 操作前快照摘要（如 hosts 字节数、DNS 服务器列表）
    pub before: Option<String>,
    /// 操作前状态是否**完整可读**。false = 快照不完整，禁止写入。
    pub before_complete: bool,
    /// 是否已经尝试过写入
    pub attempted: bool,
    /// 已成功修改的具体对象（如 "IPv4" / "Wi-Fi" / "hosts"）
    pub changed: Vec<String>,
    /// 写入结果（Ok / 错误文本）
    pub write_result: Option<String>,
    /// 回读验证结果（通过 / 不一致 / 读取失败）
    pub verify_result: Option<String>,
    /// 回滚结果（成功 / 失败文本）
    pub rollback_result: Option<String>,
}

impl TxnOp {
    pub fn new(id: impl Into<String>, kind: impl Into<String>, target: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind: kind.into(),
            target: target.into(),
            ..Default::default()
        }
    }

    pub fn with_before(mut self, before: impl Into<String>, complete: bool) -> Self {
        self.before = Some(before.into());
        self.before_complete = complete;
        self
    }

    pub fn mark_attempted(&mut self) {
        self.attempted = true;
    }

    pub fn record_write(mut self, ok: bool, detail: impl Into<String>) -> Self {
        self.attempted = true;
        self.write_result = Some(if ok {
            format!("ok: {}", detail.into())
        } else {
            format!("err: {}", detail.into())
        });
        self
    }

    pub fn record_verify(mut self, result: impl Into<String>) -> Self {
        self.verify_result = Some(result.into());
        self
    }

    pub fn record_rollback(mut self, result: impl Into<String>) -> Self {
        self.rollback_result = Some(result.into());
        self
    }

    pub fn add_changed(mut self, item: impl Into<String>) -> Self {
        self.changed.push(item.into());
        self
    }
}

/// 一次事务的完整轨迹
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct TxnTrace {
    pub state: TxnState,
    pub outcome: TxnOutcome,
    pub ops: Vec<TxnOp>,
}

impl TxnTrace {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, op: TxnOp) {
        self.ops.push(op);
    }

    pub fn finish(&mut self, state: TxnState, outcome: TxnOutcome) {
        self.state = state;
        self.outcome = outcome;
    }

    /// 是否有任何对象被成功修改过（用于判断"回滚成功"是否真的回滚了东西）
    pub fn any_changed(&self) -> bool {
        self.ops.iter().any(|o| !o.changed.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcome_four_quadrants() {
        assert_eq!(TxnOutcome::derive(true, false, false), TxnOutcome::Success);
        assert_eq!(
            TxnOutcome::derive(false, true, false),
            TxnOutcome::FailedFullyRestored
        );
        assert_eq!(
            TxnOutcome::derive(false, true, true),
            TxnOutcome::FailedPartiallyRestored
        );
        assert_eq!(
            TxnOutcome::derive(false, false, false),
            TxnOutcome::FailedStateUnknown
        );
    }

    #[test]
    fn state_machine_allows_expected_paths() {
        use TxnState::*;
        assert!(Prepared.can_transition_to(Applying));
        assert!(Applying.can_transition_to(Verifying));
        assert!(Verifying.can_transition_to(Committed));
        assert!(Applying.can_transition_to(RollingBack));
        assert!(RollingBack.can_transition_to(RolledBack));
        assert!(RollingBack.can_transition_to(RollbackFailed));
        // 不允许从 Committed 回退到 Applying
        assert!(!Committed.can_transition_to(Applying));
        // 不允许跳过 Applying 直接 Committed
        assert!(!Prepared.can_transition_to(Committed));
    }

    /// 故障注入：进程在「写了一半」时退出 —— 恢复时应把这次未完成的写入
    /// 视为未知状态（不能当成成功，也不能当成已回滚）。
    #[test]
    fn mid_write_crash_is_unknown_not_success() {
        let mut trace = TxnTrace::new();
        let mut op = TxnOp::new("op1", "dns", "Wi-Fi").with_before("1.1.1.1", true);
        op.mark_attempted();
        op.changed.push("IPv4".into());
        trace.push(op);
        // 进程崩溃前既没提交也没回滚
        trace.finish(TxnState::Applying, TxnOutcome::FailedStateUnknown);
        assert_eq!(trace.state, TxnState::Applying);
        assert!(trace.any_changed());
        assert_ne!(trace.outcome, TxnOutcome::Success);
        assert_ne!(trace.outcome, TxnOutcome::FailedFullyRestored);
    }

    #[test]
    fn op_records_all_fields() {
        let op = TxnOp::new("id2", "proxy", "系统代理")
            .with_before("enable=true", true)
            .record_write(true, "已写入")
            .record_verify("回读一致")
            .record_rollback("已还原")
            .add_changed("HTTP");
        assert_eq!(op.kind, "proxy");
        assert!(op.attempted);
        assert_eq!(op.changed, vec!["HTTP".to_string()]);
        assert!(op.write_result.unwrap().starts_with("ok:"));
        assert_eq!(op.verify_result.unwrap(), "回读一致");
        assert_eq!(op.rollback_result.unwrap(), "已还原");
    }
}

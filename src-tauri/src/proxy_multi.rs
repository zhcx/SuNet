//! 多对象写入的「部分成功」处理（阶段 2 第四节：Proxy 部分成功回滚）
//!
//! macOS 的系统代理要逐个 Network Service 用 `networksetup` 写。任何一个 service
//! 失败时，**不能让前面已成功的 service 记录丢失**；回滚必须恢复全部已修改服务，
//! 且顺序与执行顺序**相反**。
//!
//! 这里把「逐个执行 + 保留已成功项 + 逆序恢复」抽成纯逻辑，便于在 Windows 上
//! 用假实现单测（无需真实网络服务），macOS 平台层只负责提供 apply / restore 闭包。

// 该 helper 由 macOS 平台层（逐网络服务写代理）使用；Windows 构建下没有调用点，
// 由本文件单测覆盖其行为，故统一放行 dead_code。
#![allow(dead_code)]

use crate::error::Result;

/// 单个对象执行结果
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemStatus {
    Applied,
    Failed(String),
}

/// 一次「逐对象执行」的结果：保留每一个对象的成败，不因后失败而丢弃前成功
#[derive(Clone, Debug, Default)]
pub struct MultiApply {
    pub items: Vec<(String, ItemStatus)>,
}

impl MultiApply {
    /// 已成功修改、需要回滚的对象名（顺序 = 执行顺序）
    pub fn applied_ids(&self) -> Vec<String> {
        self.items
            .iter()
            .filter(|(_, s)| matches!(s, ItemStatus::Applied))
            .map(|(n, _)| n.clone())
            .collect()
    }

    pub fn failed(&self) -> bool {
        self.items
            .iter()
            .any(|(_, s)| matches!(s, ItemStatus::Failed(_)))
    }

    pub fn first_error(&self) -> Option<&str> {
        self.items.iter().find_map(|(_, s)| match s {
            ItemStatus::Failed(e) => Some(e.as_str()),
            _ => None,
        })
    }
}

/// 逐个执行；**任一失败即停**（不再写后面的对象，缩小部分写入面），
/// 但完整保留此前成功项与失败项。
pub fn run_services<F>(services: &[String], mut apply: F) -> MultiApply
where
    F: FnMut(&str) -> Result<()>,
{
    let mut out = MultiApply::default();
    for svc in services {
        match apply(svc) {
            Ok(()) => out.items.push((svc.clone(), ItemStatus::Applied)),
            Err(e) => {
                out.items
                    .push((svc.clone(), ItemStatus::Failed(e.to_string())));
                break;
            }
        }
    }
    out
}

/// 逆序恢复已成功修改的对象；返回每条恢复结果（保持逆序，便于报告）。
pub fn restore_applied_reverse<F>(applied: &[String], mut restore: F) -> Vec<(String, Result<()>)>
where
    F: FnMut(&str) -> Result<()>,
{
    let mut results = Vec::new();
    for svc in applied.iter().rev() {
        let r = restore(svc);
        results.push((svc.clone(), r));
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::AppError;
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    /// 故障注入：第一个 service 成功、第二个失败 —— 前面成功的记录必须保留，
    /// 且最终系统状态里第一个 service 真的被改了（验证系统状态而非仅返回值）。
    #[test]
    fn first_service_succeeds_second_fails_keeps_record() {
        let fake: RefCell<BTreeMap<String, bool>> = RefCell::new(BTreeMap::new());
        let services = vec!["s1".to_string(), "s2".to_string(), "s3".to_string()];
        let res = run_services(&services, |svc| {
            if svc == "s2" {
                return Err(AppError::internal("s2 写入失败"));
            }
            fake.borrow_mut().insert(svc.to_string(), true);
            Ok(())
        });
        assert_eq!(res.applied_ids(), vec!["s1".to_string()]);
        assert!(res.failed());
        assert!(res.first_error().unwrap().contains("s2 写入失败"));
        // 未继续写 s3
        assert_eq!(fake.borrow().len(), 1);
        assert_eq!(fake.borrow().get("s1"), Some(&true));
    }

    /// 逆序恢复：恢复顺序必须是执行顺序的逆序，并且恢复后系统状态整体回到初始值。
    #[test]
    fn restore_reverse_restores_all_and_untouched() {
        let fake: RefCell<BTreeMap<String, bool>> = RefCell::new(BTreeMap::new());
        fake.borrow_mut().insert("s1".into(), true);
        fake.borrow_mut().insert("s2".into(), true);
        let applied = vec!["s1".to_string(), "s2".to_string()];
        let order: RefCell<Vec<String>> = RefCell::new(Vec::new());

        let results = restore_applied_reverse(&applied, |svc| {
            order.borrow_mut().push(svc.to_string());
            fake.borrow_mut().insert(svc.to_string(), false);
            Ok(())
        });

        assert_eq!(*order.borrow(), vec!["s2".to_string(), "s1".to_string()]);
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|(_, r)| r.is_ok()));
        // 验证最终系统状态：两个都回到 false
        assert_eq!(fake.borrow().get("s1"), Some(&false));
        assert_eq!(fake.borrow().get("s2"), Some(&false));
    }

    /// 回滚本身失败也必须被记录，而不是被吞掉
    #[test]
    fn restore_failure_is_reported() {
        let applied = vec!["s1".to_string()];
        let results =
            restore_applied_reverse(&applied, |_| Err(AppError::internal("还原命令失败")));
        assert_eq!(results.len(), 1);
        assert!(results[0].1.is_err());
    }
}

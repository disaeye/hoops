//! L2 — 篮球动作与规则裁决层（规则提交、接触犯规裁决、裁判主观灰区、命令与挑战状态机、跳球、投篮执行）。

pub(in crate::engine) mod commands;
pub(in crate::engine) mod contact_adjudication;
pub(in crate::engine) mod contact_rules;
pub(in crate::engine) mod free_throws;
pub(in crate::engine) mod inbound;
pub(in crate::engine) mod ingress;
pub(in crate::engine) mod jump_ball;
pub(in crate::engine) mod pass_flight;
pub(in crate::engine) mod rebound;
pub(in crate::engine) mod referee_decision;
pub(in crate::engine) mod rules_commit;
pub(in crate::engine) mod shot_execution;
pub(in crate::engine) mod shot_flight;

# Hoops 工作区
- 架构设计：[Hoops 架构设计文档](DESIGN.md)
- Rust Crates：`hoops-spec`、`hoops-core`、`hoops-config`、`hoops-output`、`hoops-audit`、`hoops-server`、`hoops-cli`。
- 前端视图：`viewer/`（由 `hoops-server` 静态托管）。
- 校验命令：`cargo check --workspace`、`cargo test -p hoops-core --test architecture_boundaries` 与 `node scripts/verify_docs.mjs`。

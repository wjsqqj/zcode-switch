# 发布 CI（Release workflow）契约

- 推送 `v*` tag 触发发布。tag 必须指向包含本次版本及发布说明的提交。
- `package.json`、`package-lock.json`、`src-tauri/tauri.conf.json`、`src-tauri/Cargo.toml` 和 `src-tauri/Cargo.lock` 的项目版本必须一致。
- `CHANGELOG.md` 以 `## <tag>` 起始的章节会成为发布说明。
- 工作流先创建草稿，五个发行目标、Windows 便携版和三份 SHA-256 校验文件齐全才公开发布。正式版本标记 Latest，`-beta` 版本标记为预发布。
- macOS 使用 `macos-15` runner。原生构建 Apple Silicon DMG，并在同一 runner 交叉构建 Intel DMG。
- macOS 使用 `shasum -a 256`，Windows 和 Linux 使用 `sha256sum`。每份清单仅包含对应平台的本次产物。
- 草稿构建失败时先检查失败日志，未修订代码时可重跑失败的 job。修改代码或 workflow 后用新 tag 指向修订提交。

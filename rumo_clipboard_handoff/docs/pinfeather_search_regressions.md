# 搜索与分页回归样本

这里保留基于 `c0366bc` 的两份自包含测试，供维护者移植。预览版已增加收藏过滤和新的状态字段，移植时请按现行接口重建请求、游标和状态样本。不要直接将历史分支合入主线。

- [Rust 搜索](../../src-tauri/tests/search_scale_1k.rs)使用内存库生成 1,000 条记录。检查 20 页结果的顺序、中文和特殊字符匹配、插入新记录后的分页上界及跨查询游标拒绝。
- [前端分页](../../src/App.pagination.test.tsx)使用模拟宿主分三页返回 121 行。检查末页停止、加载时保持选中记录、查询切换后丢弃旧响应。

在 Windows 仓库根目录按锁文件准备依赖后运行。测试只使用合成数据，不需要外部语料库或系统剪贴板。

```powershell
cargo test --locked --manifest-path src-tauri/Cargo.toml --features test-fixtures --test search_scale_1k -- --test-threads=1
node node_modules/vitest/vitest.mjs run src/App.pagination.test.tsx --maxWorkers=1 --no-fsModuleCache
node node_modules/typescript/bin/tsc --noEmit
```

2026-12-23 在历史源码副本上用缓存依赖验证。Rust 加用 `--offline`，3 项通过。前端 3 项通过，类型检查通过。未测试外部 1,000 条及 10,000 条语料、长正文夹具或性能基准。

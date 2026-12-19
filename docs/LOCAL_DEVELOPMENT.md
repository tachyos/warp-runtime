# Warp Runtime 本机开发切片

当前可在本机验证的部分是 `warp-core` Rust 参考实现。它不宣称已经具备真实 GPU、NIC、NVMe、沙箱、Provider RPC 或跨节点迁移能力。

## 构建和测试

```sh
export PATH="/opt/homebrew/bin:/opt/homebrew/sbin:$HOME/.local/bin:$PATH"
rustfmt --edition 2024 crates/warp-core/src/lib.rs
cargo test
```

## M1 本机流程示例

当前可以在单进程内验证以下流程。

```text
Register Provider
  → Validate capabilities and environment epoch
  → Start Activation
  → Bind tenant-scoped StateBinding
  → Invoke MockInferenceProvider
  → Idempotent receipt
```

Mock Provider 不执行模型算子，也不代表 GPU 性能。它只用于验证 Provider 生命周期、请求幂等、状态权限和 fencing 语义。

## 当前实现

- Activation 生命周期和非法迁移拒绝
- activation、run epoch、attempt、fencing token 四元校验
- Provider 能力和布局硬约束
- StateBinding 完整命中、部分命中、Miss、陈旧、校验失败和权限失败
- 发布前绑定请求租户、布局指纹和运行纪元校验，跨租户或陈旧布局自动回退
- 执行计划的 guards 或状态绑定失败时 Replay fallback
- JSON 契约序列化回环测试
- NodeAgent 注册 Provider、启动 Activation 和绑定 StateBinding
- MockInferenceProvider 的幂等请求、输出摘要和 fencing 拒绝
- Provider 能力、环境纪元、租户和布局的启动前检查
- Completion 携带 fencing token 和 Provider revision，Profile 的 required layout 与 layout fingerprint 必须一致
- DeviceMemoryPool 参考切片按租户和 Activation 记账，验证容量拒绝、过期回收、陈旧释放和幂等释放，不暴露物理 GPU 指针

所有状态都保存在进程内存中。物理地址、注册内存、队列句柄和长期密钥没有进入公共结构。
# Warp 本机加速器探测

`tools/probe_node.sh` 只读取本机事实，输出节点架构、操作系统、已发现的 Metal/CUDA 加速器和固定路径 `/usr/local/cuda/bin/nvcc` 的版本。它不读取密钥、环境变量、Docker socket 或 GPU 指针。

```sh
./tools/probe_node.sh
```

在 Spark 上通过 SSH 运行同一个只读探测时，必须使用最小权限账户并把输出作为能力快照。快照进入 Warp Provider 激活证据，不能直接改变运行配置。

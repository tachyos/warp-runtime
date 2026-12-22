# Warp Runtime

> 文内版本 **v0.11**（2026-12-20）。

Warp Runtime 的目标是让推理服务可以常驻，让单个任务只在需要时占用相应资源。Agent 等工具返回时，节点有机会把空出的执行槽和显存交给排队的请求。任务恢复时，引擎可以接着使用仍然有效的计算状态。当前仅有本机参考实现，真实设备上的净收益待测。

## Tachy 生态核心原则

**数据安全和性能两手都要抓，两手都要硬，数据安全和性能在我们的生态系统中永远都是第一位重要的。**

按生态纪律 D-E38，数据安全与计算正确性是计算的基本前提。Tachy 相对同类系统的竞争优势，只能由同等约束下可复现的端到端性能和计算效率净收益证明。见[架构设计](docs/ARCHITECTURE.md)和[开发计划](docs/DEV_PLAN.md)。

所有设计、实现和性能优化都必须先保持数据身份、权限、完整性、隔离、计算正确性、回退和审计，再在相同安全边界内追求性能。不得以性能收益换取数据泄露、错误计算、权限扩大、不可审计副作用或未经验证的正确性。

**Warp** 对应中文“曲率”。它借用曲率驱动局部时空的科幻意象，表示执行封体携带状态跨越节点、Cell 和资源域。Warp Runtime 是 AI 工厂的执行容器层，承载执行封体、运行激活和执行片，不承担全局调度，也不把 OCI 镜像、Pod 或 Docker 守护进程作为最高层契约。

Warp 与 [Loom Orchestrator](https://github.com/tachyos/loom-orchestrator/blob/main/README.md) 配套使用。Loom 决定一个逻辑运行何时、在哪里以及以什么生命周期动作获得资源。Warp 在节点上验证制品与能力，建立隔离和资源租约，连接推理、Agent、工具与状态 Provider，报告完成并结算资源。Web 控制台属于 Loom 的控制和监督面，不能绕过 Loom 直接连接 Warp Provider、GPU、Docker socket 或 Podman socket。

## 命名层次

| 名称 | 中文称呼 | 设计含义 | 所属层次 |
|---|---|---|---|
| Warp Runtime | 曲率运行时 | 节点执行、Provider、沙箱和资源结算系统 | 仓库与产品 |
| Warp Bubble | 曲率泡 | 一次隔离的推理、Agent 或工具执行空间 | 执行对象 |
| Warp Profile | 曲率配置 | 不可变的制品、Provider、能力、布局和安全契约 | 运行组合 |
| Warp Capsule | 曲率封装 | 用于暂停、恢复、迁移和分叉的续体与状态封装 | 可迁移材料 |
| Warp Factor | 曲率因子 | Loom 基于环境事实计算的候选动作收益估计 | 调度派生指标 |

`Warp Bubble` 是产品层对 `ExecutionEnvelope` 的可读称呼。`Warp Capsule` 是 `Continuation` 与相关状态引用的可迁移封装。`Warp Factor` 属于 Loom 的调度决策，Warp Runtime 只消费已经通过硬约束过滤的结果。

## 设计承诺

- 正确性先于复用。状态引用、布局、租约、纪元和 fencing 失败时，Warp 拒绝发布或回退，不返回猜测结果。
- 可移植性只携带逻辑身份。GPU 指针、MR、QP、文件描述符和节点私有句柄不进入可迁移封体或 StateRef。
- 取消、停止和释放是不同事实。设备与传输停止访问，清理和结算完成后才能再次分配。
- Provider 能力必须声明且经过一致性测试。未声明的取消、恢复、迁移、分叉或沙箱能力不得被标记为可用。
- 工具默认不可信。按风险选择 Wasm、进程、微型虚拟机或更强隔离，并通过 CapabilityGrant 限制文件、网络、密钥和副作用。
- 观测旁路化。运行事实和资源结算必须可导出，但 UsageRecord、计费和控制台不得阻塞执行热路径。

## 目录

- `docs/ARCHITECTURE.md` 组件边界、对象模型、状态机和接口
- `docs/FRONTIER_REVIEW.md` 外部前沿与采用判断
- `docs/SECURITY.md` 工具沙箱、能力、制品和侧信道治理
- `docs/VALIDATION.md` 正确性、故障、性能和运维验证
- 控制台和模型控制接口的设计见 [Loom Web Console](https://github.com/tachyos/loom-orchestrator/blob/main/docs/WEB_CONSOLE.md)
- `schema/` v0.1 的逻辑 JSON Schema
- `examples/` Token 工厂和 Agent 工厂的最小执行封体
- `src/README.md` 当前实现边界
- `docs/LOCAL_DEVELOPMENT.md` 本机 Rust 构建、测试和能力边界

## 与 Tachy 生态的关系

Warp 消费 Tachy 数据层的 `DataObjectRef`、`DataDemand`、`DataBudget`、`DataLease`、`PlanBundle` 和 `Completion`。Warp 不建立第二套数据身份，也不把 `tachy-exec` 的有界数据 DAG 变成 Agent 业务图。

Warp 消费 Loom 发放的 `RuntimeActivation`、`ExecutionQuantum`、`run_epoch` 和 `fencing_token`。Loom 是调度权威，Warp 是节点执行权威。两者通过版本化契约协作，避免把控制面查询放进逐 Token 路径。

## 状态

- 设计基线已建立
- Schema 与示例可离线解析
- `warp-core` 已实现确定性 Activation 状态机、四元 fencing 校验、Provider 能力和布局硬约束、StateBinding 发布检查、Replay fallback、NodeAgent 和 MockInferenceProvider
- 真实运行时、沙箱、Provider SDK、数据面和真实 GPU 接入尚未实现。M6 与 Spark 的模型部署、CUDA/TensorRT Provider 以及 Docker/NVIDIA Runtime 适配仍属于后续实现阶段
- 远端仓库创建与发布需另行完成，当前已建立本地 Git 仓库并提交

## 离线检查

```sh
python3 tools/check_design.py
export PATH="/opt/homebrew/bin:/opt/homebrew/sbin:$HOME/.local/bin:$PATH"
rustfmt --edition 2024 crates/warp-core/src/lib.rs
cargo test
```

## 开源策略与许可

按 D-E39，Tachy 计划通过开源软件发展新一代智算集群生态。Warp 的开源目标是让集群开发者能自行接入执行后端，复现实例激活、状态交接、取消及回收测试，并通过公开接口接入 Tachy Data Layer 的标准系统实现。各项软件的公开范围和许可以实际发布版本为准。

本仓库采用 Apache License 2.0，完整条款见 `LICENSE`。

我们保留调整、修改开源策略和许可条款的权利。调整后的策略和条款适用于其公布后的版本；既有版本仍以发布时附带的许可条款为准。

## 更改记录

- v0.11（2026-12-20）：按 D-E38、D-E39 说明节点交接的性能目标、对照与开源范围。

- v0.9（2026-12-18）：加入模型制品部署、M6/Spark Provider 能力快照、CUDA 绝对路径探测和 Docker/NVIDIA Runtime 适配器设计。

- v0.7（2026-12-18）：加入 NodeAgent、MockInferenceProvider、请求幂等回执和本机 Provider 生命周期测试。
- v0.8（2026-12-18）：加入 Completion fencing token、Provider 修订版本传播、RuntimeProfile 内部布局一致性校验、制品和 Warp Capsule 验证。
- v0.6（2026-12-18）：补充 StateBinding 的请求租户、布局指纹和 run_epoch 发布前检查。
- v0.5（2026-12-18）：加入 `warp-core` 本机 Rust 参考实现、fencing 和能力校验测试、Replay fallback 和本机开发说明。
- v0.4（2026-12-17）：补充 Tachy 生态核心原则的显式约束，并与数据安全、计算正确性和性能验证边界对齐。
- v0.3（2026-12-17）：补充 Web 控制台、模型控制接口和 Loom 审批边界，明确控制台故障不能阻塞已授权执行。
- v0.2（2026-12-16）：将产品语义统一为 Warp Runtime（曲率运行时），增加 Warp Bubble、Warp Profile、Warp Capsule 和 Warp Factor 的跨仓命名边界，并将仓库目录改为 `warp-runtime`。
- v0.1（2026-12-15）：建立执行容器的设计、Schema、示例和离线检查。

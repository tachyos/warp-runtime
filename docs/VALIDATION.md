# Warp 验证计划

> 文内版本 **v1.7**（2026-12-20）。当前为验证设计，不是已通过的测试报告。

## A. 契约门

`runtime-profile.v0.3.json` 中的新契约执行引用必须使用类型化的 `owner:kind:id@version#sha256=<digest>`。`inference_plan_ref` 只能使用 `tachy-infer:infer-plan`，`backend_variant_ref` 只能使用 `tachy-infer:backend-variant`。`runtime_kind=inference` 或 `model_instance` 时，两者必须同时存在并带摘要。`agent` 和 `tool` Profile 必须省略或显式置空这两个字段。Schema、Rust 验证器和负向样例必须按同一矩阵执行。`runtime-profile.v0.1.json` 只用于历史兼容读取，v0.2 只用于过渡读取，不能作为新执行契约发布。

## A.1 本机 Rust 参考实现

- `warp-core` 单元测试覆盖 Activation 生命周期、activation/run epoch/attempt/fencing token 四元校验、Provider 能力和布局硬约束、StateBinding 发布分类、Replay fallback、NodeAgent 和 MockInferenceProvider。
- 本机测试只能证明单进程确定性语义，不能证明真实 GPU、沙箱、Provider RPC、网络传输或跨节点迁移。

- `tools/probe_node.sh` 的输出必须是有效 JSON，且只包含公开能力事实。M6 预期记录 arm64 和 Metal，Spark 预期记录 aarch64、CUDA 13.0 和 NVIDIA 设备。探测失败时必须阻止能力升级，不能猜测版本。
- DeviceMemoryPool 必须通过容量不足、零大小、租户漂移、epoch/attempt/fencing 漂移、过期回收和重复释放负向测试。测试不得把逻辑租约当作真实显存性能证据。



## Tachy 生态核心原则

**数据安全和性能两手都要抓，两手都要硬，数据安全和性能在我们的生态系统中永远都是第一位重要的。**

所有设计、实现和性能优化都必须先保持数据身份、权限、完整性、隔离、计算正确性、回退和审计，再在相同安全边界内追求性能。不得以性能收益换取数据泄露、错误计算、权限扩大、不可审计副作用或未经验证的正确性。

- Schema 序列化与反序列化往返
- `RuntimeProfile.artifact_closure` 的 `id`、`revision`、`digest` 和 `signature_ref` 必须与 Rust `ArtifactRef` 一一对应
- `RuntimeProfile` 的 `required_capabilities`、`layout_fingerprint` 和 `environment_epoch` 必须与 Rust 类型保持字段级往返一致，禁止 Schema 接受 Rust 无法安全解释的字段
- 未知核心字段、未知枚举和错误版本明确拒绝
- `profile_revision`、`run_epoch`、`attempt` 和 `fencing_token` 缺失时拒绝
- 不可移植字段扫描，禁止裸指针、MR、QP、文件描述符和长期密钥
- Provider 能力声明与实际负向测试一致

## A.2 TachyAware RouteDecision 激活门

Warp 将 `RouteDecision` 视为不可信候选。Activation 前重新验证 RouteScope 签名、tenant、RunEpoch、租约 epoch、fencing token、模型修订、布局指纹、环境纪元、Provider revision、数据预算、Completion 引用和决定有效期。任何不匹配都必须拒绝或进入 Loom 已批准的回退，不能因为端点可达或框架缓存命中而放行。

测试覆盖过期投影、旧 RouteDecision、重复激活、承诺违约、部分 Completion、取消后的迟到完成、NodeAgent 失联和 Control 失联。验证记录使用 `scope_id → request_id → decision_id → activation_id → completion_id` 关联。真实 GPU、Provider RPC 和跨节点迁移仍需单独实机证据。

- v1.6（2026-12-19）：增加 TachyAware RouteDecision 的 Activation 二次验证、证据关联和失联安全行为门。

## B. 正确性门

- 完整命中、部分命中、Miss、陈旧、校验失败和权限失败分类稳定
- StateBinding 发布前必须匹配请求租户、布局指纹和 run_epoch，跨租户或布局漂移必须拒绝
- 旧纪元无法提交事件、状态、工具结果、释放或续租
- 取消意图、执行停止和资源结算可独立观察
- Profile 升级不改变既有运行语义
- 父运行结束不会错误回收子运行仍使用的持久状态
- 工具超时、不确定结果和重复结果不会制造重复副作用

## C. 故障注入

最小矩阵包括 GPU reset、Provider 进程崩溃、节点失联、控制面陈旧、数据服务不可用、KV 校验失败、部分 KV 命中、旧 Activation 迟到完成、旧 Activation 迟到取消、工具执行后连接断开、制品撤回和沙箱启动失败。

每个场景都需要记录输入封体、运行纪元、能力快照、状态版本、实际结果、回退原因和资源结算。

## D. 性能和经济对照

使用同模型、同硬件、同轨迹、同质量和同 SLO，至少比较

1. 直接推理引擎路径
2. Warp 运行时但无状态恢复优化
3. Warp 加数据层状态提示
4. 最强可复现的云原生或专用替代方案

Token 工厂记录 TTFT、TPOT、E2E、合格 Token、GPU 空转、数据就绪时延、复制字节、恢复流量和能耗。Agent 工厂记录 JCT、成功任务、工具等待、沙箱驻留、恢复次数、副作用结算和每个成功任务的总成本。

短请求、低前缀复用、远程读取高于重算、极短工具等待、混载尾延迟放大和预取误判必须保留为负面对照。未形成基线前不写收益比例。

按 [D-E38 的节点交接设计](ARCHITECTURE.md)分两步核算。先固定引擎、数据路径和动作序列，对比直接调用与仅接入 Warp 的授权至有效计算、取消至可复用时延。直接调用若缺少等价保护，只可用于诊断开销。再固定调度策略和请求到达轨迹，允许调度器按实际归还的容量重新派发，分别开关等待期回收与恢复预取，保留两者联合组。基线保留常驻模型、原生批处理、缓存和可用卸载。

按租户报告工具回执至恢复首个可发布 Token 的 P99、占用显存随时间的积分、被其他请求实际复用的部分，以及每 GPU 小时按时通过验收的任务数。计入预留、误取、传输、核验、清理、取消、拒绝、超时及回退消耗。租约到期或逻辑池余额增加不能独立证明物理显存可用。

## E. 运维门

- 干净节点无 Docker 守护进程和 Kubernetes API 也能安装、升级、排空、恢复和导出事实
- Provider、沙箱、制品和驱动版本可审计
- 节点维护期间新 Activation 被拒绝，旧 Activation 按安全点排空或迁移
- 观测和 UsageRecord 失败不阻塞已提交事实和安全回退

## F. 模型部署门

- ArtifactManifest 的来源、签名、摘要、许可证、SBOM 和撤回状态在激活前验证
- 下载、缓存、预热、Canary、健康检查、正确性测试、性能测试和激活分别产生可重放事实
- 摘要、Profile、Provider、驱动或环境纪元漂移会阻止激活并保留回滚路径
- M6 Provider 记录 Metal、MLX、Core ML、统一内存和实际执行单元事实
- Spark Provider 使用 `/usr/local/cuda/bin/nvcc` 绝对路径探测并记录 CUDA 版本、驱动、aarch64、Docker NVIDIA Runtime 和 cgroup 事实
- NodeAgent 的容器适配调用不向 Console 暴露 Docker socket，容器 ID、镜像摘要和资源限制进入 Activation 证据
- 模型输出和浏览器字段不能改变 Artifact 来源、Profile、能力、资源或网络出口
- 五类推理框架适配器共享 InferPlan、StateContract、BackendVariant 和 Completion 门，框架特有优化失败时进入明确 Replay 或安全重算
- 框架内部的 batch、KV 和 engine 状态不会进入可迁移 Warp Capsule，除非已经由 StateContract 转换为 Tachy 数据层引用

## 更改记录

- v1.7（2026-12-20）：按 D-E38 分开测量交接成本与容量重新分配后的实际收益。

- v1.5（2026-12-19）：增加 v0.3 Schema 的类型化引用 pattern 和属主 kind 负向验证门。
- v1.3（2026-12-19）：增加 Warp 执行引用语法、摘要、属主和 kind 的负向验证门。

- v1.2（2026-12-19）：补充 Warp v0.2 Schema 与 Rust `RuntimeProfile` 的字段级往返门，明确 v0.1 仅作历史兼容读取。

- v0.9（2026-12-19）：修正 v0.2 Runtime Profile Schema，使其与 Rust `RuntimeProfile` 完整往返，保留 v0.1 历史兼容边界。

- v1.1（2026-12-19）：增加 RuntimeKind 条件可空性、ArtifactRef 往返、引用格式和 PlanBundle 桥接负向验证门。

- v0.7（2026-12-18）：加入五类推理框架适配器共享契约和 Capsule 隔离门。

- v0.6（2026-12-18）：加入 F 模型部署、M6/Spark Provider、CUDA 工具链探测和 Docker/NVIDIA Runtime 适配验证门。

- v0.8（2026-12-18）：加入 Completion fencing、Provider revision、Profile layout drift 和 Capsule/Profile 验证门。
- v0.9（2026-12-18）：加入 M6/Spark 只读加速器探测和 Warp Profile 推理契约引用验证门。
- v1.0（2026-12-19）：增加 RuntimeKind 条件可空性、引用格式和 PlanBundle 桥接负向验证门。
- v0.7（2026-12-18）：加入 NodeAgent、MockInferenceProvider 和 Provider 生命周期本机测试门。
- v0.5（2026-12-18）：加入 `warp-core` 本机测试门和单进程能力边界。
- v0.4（2026-12-17）：补充 Tachy 生态核心原则的显式约束，并与数据安全、计算正确性和性能验证边界对齐。
- v0.3（2026-12-16）：统一 Warp 曲率命名并加入 Warp Bubble 与 Warp Factor 边界。

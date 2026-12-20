# Warp Runtime 架构设计

> 文内版本 **v0.24**（2026-12-20）。
> 文档定位：AI 工厂执行容器与节点运行时的设计基线。本文只描述 Warp 的职责，不替代 Tachy 数据层标准或 Loom 调度器设计。

## Console CLI 与联合预检

Warp 向 Console 提供 Provider 和执行能力事实。能力摘要必须明确区分 Profile 验证、租户绑定、环境纪元、Completion fencing 等已经有参考切片的安全边界，以及真实 GPU 生命周期、NodeAgent、Provider SDK、沙箱和跨节点迁移仍未接入的部分。`tachyctl` 不直接连接 Warp Provider，Console 的联合预检只消费带版本和来源的摘要。

Warp 的能力事实不能授予执行权限。真正的 Activation 必须继续经过 Loom 命令、Warp 本地硬约束、资源租约、fencing 和 Completion。任何能力缺失或环境纪元漂移都应进入拒绝或安全回退，不能为了性能比较而降级为“可用”。

## 0. 命名与对象关系

v0.3 Runtime Profile Schema 与 `warp-core::RuntimeProfile` 保持字段级一致，包含 `RequiredCapabilitiesContract`、`layout_fingerprint` 和 `environment_epoch`，并固定 `infer-plan` 与 `backend-variant` 的属主和 kind。v0.1 Schema 保留为历史兼容读取格式，v0.2 仅用于过渡读取，新发布的执行契约必须使用 v0.3。

## Tachy 生态核心原则

**数据安全和性能两手都要抓，两手都要硬，数据安全和性能在我们的生态系统中永远都是第一位重要的。**

所有设计、实现和性能优化都必须先保持数据身份、权限、完整性、隔离、计算正确性、回退和审计，再在相同安全边界内追求性能。不得以性能收益换取数据泄露、错误计算、权限扩大、不可审计副作用或未经验证的正确性。

Warp 对应中文“曲率”，Tachy 对应中文“跃迁”。在本架构中，曲率表示执行封体跨越计算节点、Cell 和资源域时保持状态、权限和运行纪元一致。

- **Warp Runtime（曲率运行时）** 是本仓库和节点执行系统的名称。
- **Warp Bubble（曲率泡）** 是一次受资源、状态、权限和运行纪元保护的执行空间，对应 `ExecutionEnvelope` 的产品化称呼。
- **Warp Profile（曲率配置）** 是不可变的 Provider、制品、能力、布局、沙箱和观测组合，对应 `RuntimeProfile`。
- **Warp Capsule（曲率封装）** 是暂停、恢复、迁移和分叉使用的续体与状态引用组合，对应 `Continuation` 的可迁移产品视图。
- **Warp Factor（曲率因子）** 是 Loom 产生的动态调度估计，不属于正确性依据，也不进入 Warp 的启动必填契约。

协议字段继续使用稳定的通用名称，产品界面和文档可以显示 Warp 名称，避免把品牌词写入数据层身份和底层 ABI。

## 1. 场景与边界

跨仓推理和数据契约统一遵循生态权威文档 `tachy-ecosystem/docs/CONTRACT_REFERENCE_AND_PLAN_BUNDLE_BRIDGE.md`。Warp 的推理 Profile 只接受部署级 `InferPlan` 与 `BackendVariant` 的成对引用，不直接接受 TachyInfer `IncrementalPlan`。数据执行仍沿 `DataDemand → LogicalPlan → PlanBundle → TransferRequest → Completion` 链路进行，Warp 只绑定已验证的引用和运行事实。

### 1.1 Token 工厂

Token 工厂持续运行模型实例，接收 `InferenceRun`，执行 Prefill 和 Decode，并输出满足质量和服务等级目标的 Token。它需要把模型权重、引擎版本、并行拓扑、KV 布局、HBM 预算、数据需求和取消语义绑定起来。Warp 负责把推理 Provider 安全地放进节点执行空间，并让每次活跃执行拥有可审计的 `RuntimeActivation`。模型计算、采样和连续批处理仍由推理引擎负责。

典型生命周期如下

```text
提交 InferenceRun
  → 校验 RuntimeProfile 与模型制品
  → 获得 RuntimeActivation 与 ExecutionQuantum
  → 连接 InferenceProvider
  → 请求 Tachy DataDemand
  → 执行 Prefill／Decode
  → 持久化结果引用与观测
  → 完成、取消或安全回退
```

### 1.2 Agent 工厂

Agent 工厂运行长生命周期的 `AgentRun`。Agent 可以调用模型、创建 `ToolRun`、等待外部事件、分叉子运行、请求人工确认，并在节点失效后从事件偏移和状态引用恢复。Warp 不解释 Agent 的动态业务图，也不决定工具是否应该被调用。它负责执行一次被 Loom 授权的 Provider 调用或工具沙箱，验证能力，接收 fencing token，提交结果并结算资源。

工具调用必须先写意图，再取得工具租约，执行后写入结果或不确定状态，最后发布给父运行。超时不等于没有副作用，取消不等于资源已经释放。

### 1.3 Warp 的职责

- 验证不可变制品、RuntimeProfile、Provider 能力和撤回状态
- 发现节点资源、拓扑、GPU、NIC、NVMe 和已验证能力
- 建立 ExecutionEnvelope、RuntimeActivation 与本地执行绑定
- 将 ExecutionQuantum 的资源租约映射到 CPU、GPU、HBM、DRAM、网络和 NVMe
- 创建推理引擎连接、Agent Runtime 连接和工具沙箱
- 校验 StateRef、布局指纹、数据租约、版本和环境纪元
- 在安全点执行暂停、恢复、取消、排空和释放
- 上报 Completion、RunEvent、资源使用、失败分类和路径证据
- 在 Loom、Factory 或观测服务短暂失联时采取有界安全行为

### 1.4 Warp 不做什么

- 不替代 Loom 的 Factory、Cell、准入、排序、公平和跨节点调度
- 不替代 `tachy-exec` 的计划编译、分布式数据协调和数据回退选择
- 不实现模型算子、采样、连续批处理或 Agent 业务图
- 不把 Docker、OCI、Pod 或 Kubernetes API 作为运行时权威
- 不承诺迁移裸 GPU 上下文、显存地址、QP 或未提交外部副作用
- 不因容器被移除而默认宣称性能提升

## 2. 对象模型

```text
ExecutionEnvelope
  ├── ArtifactRef
  ├── RuntimeProfileRef
  ├── ResourceContract
  ├── StateRef[]
  ├── SecurityContract
  ├── QualityContract
  └── RecoveryPolicy

Loom → RuntimeActivation
     → ExecutionQuantum
     → run_epoch + fencing_token

Warp → Provider instance
     → StateBinding
     → Completion + Usage facts
```

### 2.1 ExecutionEnvelope

封体描述一次可验证的执行契约。产品层将它称为 Warp Bubble。它不等于容器镜像，不能携带裸指针、长期密钥或节点私有路径。

```text
ExecutionEnvelope {
  envelope_id
  kind: model_instance | inference_run | agent_run | tool_run
  tenant_id
  artifact_ref
  profile_ref
  resource_contract
  state_refs[]
  continuation_policy
  security_contract
  quality_contract
  recovery_policy
  created_run_epoch
}
```

### 2.2 RuntimeProfile

RuntimeProfile（产品层称为 Warp Profile）是不可变的 Provider 与制品闭包。发布前完成签名、依赖、能力和一致性测试。运行一旦创建，绑定固定的 `profile_revision`。新版本通过新修订发布，不得热补丁重写既有运行。

Provider 能力至少包括 `cancellable`、`checkpointable`、`continuable`、`migratable`、`forkable`、`external_execution`、支持的布局、沙箱和出口策略。能力声明是必要条件，不是事实证明。Warp 必须在启动、取消、崩溃、恢复和释放测试中复核声明。

### 2.3 RuntimeActivation

RuntimeActivation 是一次 Run 在某个 Provider 上的实际实例。一个 Run 可以依次拥有多个 Activation。`starting`、`active` 和 `stopping` 仍占用相应容量，释放需有设备清理和结算证据。取消或租约到期仅停止使用权，不等于容量已经可用。

```text
RuntimeActivation {
  activation_id
  run_id
  run_epoch
  quantum_id
  provider_id
  runtime_instance_id
  node_id
  attempt
  state
  resource_settlement
}
```

### 2.4 ExecutionQuantum

ExecutionQuantum 是一次有界的活跃资源租约。它可以覆盖一次 Prefill、一段 Decode、一轮工具执行或一次恢复预取。它不是逐 Token 全局许可。每个 `authoritative` 运行纪元最多允许一个业务写者。并行数据任务可以是 `data_only`，但不能因此取得 Run Journal 写权限。

### 2.5 StateRef 与 StateBinding

Warp 只保存上层 StateRef 的应用剖面，数据身份仍由 Tachy `DataObjectRef` 负责。绑定结果区分完整命中、部分命中、Miss、陈旧、校验失败和权限失败。物理地址、MR、QP、GPU 指针和节点私有句柄只能存在于短生命周期的本地 `StateBinding`，不能写回可迁移状态。

## 3. 执行和安全状态机

### 3.1 Activation

```text
Proposed → Validating → Starting → Active
                                   ├→ Pausing → Suspended
                                   ├→ Canceling → Stopping → Released
                                   ├→ Completing → Released
                                   └→ Failed → Released
```

- `Validating` 检查制品、Profile、能力、权限、资源、环境纪元和状态布局
- `Starting` 建立 Provider 和沙箱，但尚未声明业务结果
- `Active` 允许在有效 Quantum 内执行
- `Pausing` 只在安全点保存续体和状态引用
- `Canceling` 只提交取消意图，不能提前释放缓冲
- `Released` 只有在资源和副作用均完成结算后才能进入

### 3.2 工具副作用顺序

```text
PersistToolIntent
  → AcquireToolLease
  → ExecuteTool
  → PersistToolOutcome
  → PublishOutcome
  → ReleaseLease
```

Warp 对外部副作用只承诺基于幂等键、回执和补偿的重复抑制。无法验证外部结果时进入 `uncertain`，交由 Loom 的 Agent 运行权威处理，不自动重放。

### 3.3 Fencing

每次权威切换、跨 Cell 迁移或旧执行仍可能存活的恢复都携带新的 `run_epoch`。Warp 在本地拒绝旧纪元的状态提交、工具结果、缓冲释放和资源续租。迟到的旧实例可以完成清理，但不能产生新业务事实。新实例必须同时匹配 `activation_id`、`run_epoch`、`attempt` 和 `fencing_token`。

## 4. Provider 接口

| Provider | Warp 调用的能力 | 不得取得的权威 |
|---|---|---|
| InferenceProvider | 模型实例、Prefill／Decode、流式输出、取消、引擎观测 | RunEpoch、根预算、跨请求公平 |
| AgentRuntimeProvider | Session、Turn／Step、运行时日志偏移、续体 | 资源租约、根预算、状态身份 |
| ToolRuntimeProvider | 沙箱、轻量虚拟机、网络出口、工具结果 | 未提交副作用的发布权 |
| ArtifactProvider | 制品拉取、签名验证、撤回查询 | 运行权限和数据身份 |
| StateProvider | DataObjectRef、DataDemand、DataLease、Completion | 第二套数据身份和完成语义 |

Provider API 以逻辑操作描述，具体 RPC 编码另定

```text
ValidateProfile(profile_ref, node_facts)
StartActivation(run_id, run_epoch, quantum_id, profile_ref)
BindState(state_ref, capability, data_lease)
Invoke(request, deadline)
CancelActivation(activation_id, run_epoch, attempt)
CheckpointContinuation(run_id, run_epoch, event_offset)
SettleActivation(activation_id, outcome, resource_settlement)
```

每个操作都要返回稳定错误分类和关联标识。查询接口不能成为数据面同步依赖。

### 4.1 推理框架 Provider 适配

Warp 的 `InferenceProvider` 通过 TachyInfer Adapter Registry 接入 vLLM、SGLang、TensorRT-LLM、TGI 和 DeepSpeed-FastGen。适配器接收已签名的 `InferPlan`、`StateContract`、`BackendVariant` 和 `RuntimeProfile`，负责启动具体框架、提交请求、绑定状态、取消、检查点和收集 Completion。

框架内部的调度器、连续批处理、PagedAttention、RadixAttention、KVCacheManager、Dynamic SplitFuse 和 sampler 都属于局部执行实现。它们不能创建第二个 Run 权威、修改租约、跳过 StateLease、改变租户范围或发布未验证的 Completion。适配器必须记录框架版本、runtime ABI、engine 或 wheel 摘要、provider revision、设备架构和环境纪元。

Spark 上的 TensorRT-LLM、vLLM、SGLang 和 DeepSpeed-FastGen 必须共享同一套 ArtifactManifest、ProviderCapabilities、资源契约和正确性测试。TGI 适配器保留兼容与迁移用途。M6 走 Metal、MLX 或 Core ML Provider，不把 CUDA 运行时假定为跨设备通用能力。

### 4.2 Web 控制台边界

Web 控制台属于 Loom 的控制和监督面。Warp 不向浏览器、模型 Worker 或普通运维脚本暴露可以绕过 `RuntimeActivation`、`ExecutionQuantum`、租约和 fencing 的直接执行接口。

Warp 向 Loom 和控制台后端提供受控的事实输出

- Node、Provider、Bubble、Activation 和 Quantum 状态
- StateBinding、Completion、资源结算和错误分类
- Profile、制品、能力快照和撤回状态
- 安全事件、沙箱事件和不确定工具结果
- GPU、HBM、CPU、NIC、NVMe 和本地租约摘要

控制台对 Warp 的暂停、恢复、取消、排空、隔离和回收操作必须通过 Loom Command API 生成带 `run_id`、`run_epoch`、`expected_version` 和幂等键的命令。Warp 只接受已经通过策略、权限、能力和 fencing 检查的执行契约。

模型不能直接连接 Warp Provider、GPU、Docker socket、Podman socket、节点 shell 或本地状态句柄。模型提出的动作由 Loom 进行硬约束检查和人工审批，再由 Warp 执行已经授权的 `RuntimeActivation`。

控制台、模型 Worker 和观测系统故障不能阻塞已经授权的 Warp Bubble。Warp 在控制面短暂失联时只执行已有租约和恢复策略，拒绝新增未授权能力，并导出可重放的本地事实。

## 5. 节点隔离模型

Warp 根据工具风险选择隔离等级

| 风险 | 默认隔离 | 资源与数据限制 |
|---|---|---|
| 可信模型引擎 | 独立进程或设备资源分区 | 制品只读、显存配额、租户缓存命名空间 |
| 受信工具 | 受限进程或 Wasm 组件 | WASI 能力、文件白名单、无默认网络 |
| 不可信代码 | Firecracker 等微型虚拟机 | 独立内核、最小设备、显式出口和短期凭据 |
| 高影响外部操作 | 微型虚拟机加策略执行点 | 两位独立人类批准、调用前验权和外部回执核对 |

Wasm 适合低延迟和可复现的纯工具。微型虚拟机适合更强隔离，但仍要治理共享硬件的侧信道、供应链、出口和授权滥用。沙箱阻止进程越界，不能替代工具策略、能力最小化和提示注入防护。

## 6. 交付组件

首个可交付切片由五部分组成

1. 节点运行包，包含 Warp 代理、能力发现、Provider、制品验证和沙箱适配
2. Provider SDK 与一致性测试，覆盖能力负向测试、取消、恢复、结算和错误分类
3. 制品签名、撤回、分发和回滚工具
4. 运行事实导出，包括 Activation、StateBinding、Completion、资源结算和安全事件
5. 本地故障注入工具，能模拟 GPU reset、Provider 崩溃、数据 Miss、旧纪元写入和工具不确定结果

## 6.1 模型制品部署和节点 Provider

Warp 接收 Loom 生成的部署阶段 `ExecutionEnvelope`，完成制品清单、签名、摘要、许可证、SBOM、RuntimeProfile、Provider 能力、资源契约和环境纪元验证。Warp 不接受来自浏览器、模型输出或 Docker CLI 的未签名启动参数。

部署阶段可以包含下载后校验、缓存准备、模型预热、Canary、健康检查、正确性测试和性能测试。每个阶段都绑定 `run_id`、`run_epoch`、`activation_id`、`profile_revision`、`artifact_manifest_digest` 和 `fencing_token`。摘要或 Profile 漂移会在激活前拒绝。

M6 Provider 记录 Metal、MLX、Core ML、CPU、GPU、Neural Engine 和统一内存事实，以实际启动和执行报告为准。Spark Provider 使用 `/usr/local/cuda/bin/nvcc` 的绝对路径探测 CUDA 编译器，记录版本、驱动、架构、运行库和 Docker NVIDIA Runtime 事实。PATH 中的工具缺失不能改变已探测的绝对路径事实，版本漂移必须触发重新探测和能力快照更新。

Docker/NVIDIA Runtime 是 Spark 的部署适配器。Warp NodeAgent 通过受控本地接口调用适配器，并把容器 ID、镜像摘要、GPU 请求、cgroup 和退出事实纳入 Activation 证据。控制台不连接 Docker socket。Warp 的租约、fencing、资源结算和回滚语义不由 OCI 镜像或 Docker 守护进程替代。

模型激活必须经过健康、正确性和策略要求的测试。下载完成、缓存完成、预热完成、Canary 通过和正式激活是独立事实。失败时保留上一可用修订或进入隔离状态，不把部分制品或未验证 Provider 报告为可用。

## 7. 关键不变量

- 旧 `run_epoch` 永远不能写入新纪元的事件、状态或副作用
- 任何未验证布局、校验、租约、请求租户或权限的状态都不得发布为可用
- 部分命中不得伪装成完整命中
- `CancelRequested`、`Stopped`、`Settled` 必须可区分
- RuntimeProfile 更新不得静默改变既有 Run
- Provider 未声明的能力不得被调度器使用
- UsageRecord 派生失败不得阻塞安全回退，也不得伪造有效产出
- 工具输出、检索内容和模型文本不能直接修改 CapabilityGrant、网络出口或资源契约

## 7.1 数据层性能承诺的执行边界

Warp 只接收 Loom 绑定到 `ExecutionEnvelope` 的可选 `DataPerformanceCommitment` 引用。
它在激活和数据绑定阶段重新检查承诺的签名、摘要、环境纪元、布局指纹、租约、
fencing 和有效期。Warp 不把 `Estimate` 当作资源保证，也不自行创建
`DataObjectRef`、`DataDemand` 或缓存索引。

`Reservation` 的前置条件不满足时，Warp 必须拒绝激活或返回明确的回退请求。已
建立的传输以 Tachy Data Layer `Completion` 为数据事实，必须分别验证完整性、
消费者可见性、布局兼容和当前租约。性能违约只产生可审计的
`DataPerformanceViolation`，不能伪造成功 Completion，也不能跳过释放前的在飞引用结算。

承诺检查放在 Activation、阶段边界和 Completion 处理路径。Warp 不在逐 Token、
逐 Decode 或 GPU kernel 路径同步访问数据层控制面。

Warp 还必须向 Loom 汇报 Activation 和 Quantum 级动态事实，包括资源租约等待、实际 GPU、HBM 或统一内存占用、Provider 启停、取消、Completion 时延、数据绑定等待、回退和释放结算。Warp 汇报的是运行事实，不是调度权威。Loom 可以使用这些事实进行安全点重排和动态性能感知，但不能依据观测跳过 Warp 的本地安全门。

## 8. 当前实现边界

v0.8 增加了 `warp-core` 本机 Rust 参考实现。它覆盖确定性 Activation 生命周期、activation/run epoch/attempt/fencing token 校验、Provider 能力和布局硬约束、StateBinding 发布分类、Replay fallback、NodeAgent、MockInferenceProvider、Completion fencing token、Provider 修订版本传播、RuntimeProfile 内部布局一致性、制品验证和 Warp Capsule 检查。当前还提供 `DeviceMemoryPool` 逻辑租约切片，验证容量、租户、fencing、过期回收和幂等释放，不暴露物理 GPU 指针。尚未实现真实节点代理守护进程、GPU 生命周期、沙箱、Provider SDK、跨节点迁移、真实数据面、Console API 或性能门。任何性能结论必须在同模型、同硬件、同轨迹、同质量与同服务等级的对照实验中形成。

## 9. 服务化与集群节点控制

服务端口遵循生态 `SERVICE_PORTS.md`，Warp Provider 默认使用 `7313`。控制面
端口不传输 GPU、KV 或模型数据。

`warp-core` 目前是单进程参考库。真实 Warp Runtime 需要增加 Node Control API、NodeAgent 守护进程、Provider 生命周期管理、Runtime Image/Profile Registry 客户端、设备资源控制、沙箱适配、健康检查、日志摘要、Completion 导出和故障恢复。它们必须复用现有 Activation、fencing、StateBinding、DeviceMemoryPool 和 Completion 契约。

Warp Node Control API 只接受来自 Loom 或经过 Console 策略批准的签名执行契约。浏览器、模型和 Docker CLI 不能成为调用方。最小接口如下：

```text
GET  /v1/node
GET  /v1/node/capabilities
POST /v1/node/reprobe
POST /v1/activations
POST /v1/activations/{activation_id}/submit
POST /v1/activations/{activation_id}/cancel
POST /v1/activations/{activation_id}/checkpoint
POST /v1/activations/{activation_id}/drain
POST /v1/activations/{activation_id}/release
```

NodeAgent 是节点唯一写入口。它负责把 Profile、Artifact、Provider、设备和资源契约绑定到 Activation，并将容器 ID、镜像摘要、原生包摘要、设备事实、退出状态和资源结算写入证据。M6 可以使用原生 MLX/Metal/Core ML Provider，Spark 可以使用 CUDA/TensorRT/vLLM/SGLang Provider，接口和安全门保持一致。

Warp Profile 不是镜像。镜像或原生运行包是分发制品，Profile 是引用制品、模型、InferPlan、BackendVariant、设备、资源、状态、沙箱和回滚策略的不可变执行契约。Warp Bubble 是已激活的 Profile 实例。

## TachyAware 激活接缝

Warp 把 TachyAware 的 `RouteDecision` 当作不可信的候选决定。进入 Activation 前，Warp 必须重新验证 RouteScope 签名、RunEpoch、租约 epoch、fencing token、模型和布局指纹、环境纪元、Provider 能力、数据预算、Completion 引用和 RouteDecision 有效期。任何字段漂移都进入拒绝或 Loom 预先批准的回退。

Warp 是节点侧唯一的执行写入口。它不能接受路由器直接修改资源、扩展权限或发布 Completion。RouteDecision 的 `actual_path_intent` 只表达已批准的本地复用、远端加载、预取后运行、重算或恢复意图，真实路径和完成语义仍由 Data Layer Completion 记录。

NodeAgent 只向 TachyAware 提供带环境纪元、能力版本、租约状态和新鲜度的事实投影。过期的权威事实直接失效。只有仍获授权的候选可按性能样本的新鲜度降权。

## 10. 分域执行和发布

D-E36、D-E37 在节点上有四个执行点，均使用已认证的本地快照和资源所有权记录。接口设计见[开发计划](DEV_PLAN.md)和[安全设计](SECURITY.md)。

| 边界 | 需要交叉核对的事实 | 失败处置 |
|---|---|---|
| 准备激活 | 服务端委托、签发范围、请求和端点的租户、项目、隔离域、用途、版本、预算、隔离能力、运行与环境纪元。解析两条推理引用及 InferPlan 内的正确性契约 | 不信任请求回显。缺域、错域、策略撤销、证据过期或能力不足，拒绝激活，禁止静默降低隔离 |
| 状态绑定 | 当次需求、对象修订、布局、分片、连续前缀、数据租约与 fencing、TransferBinding、缓冲及注册代次、消费者同步 | 已驻留也要证明身份和可见性。仅在计划允许时消费完整验证的区间，缺口由获准路径补齐，旧成功不得顶替新尝试 |
| Prefill 交接与输出 | 绑定 Prefill 尝试的有效回执，核实全部必需层与分片，核对当前 Activation、Quantum、运行纪元、策略和有效期。按契约验证草稿或整段结果 | 拒绝、取消、超时、同步未完成不得启动 Decode。待验输出独立缓冲，不进流、精确 KV 或工具。撤权后不再发布 |
| 停用与重用 | 先围栏新访问，排空已提交设备工作和传输，确认在飞引用归零，撤销映射及注册，按域清理或销毁，确认后递增代次并交还 | 到期、超时、失联或旧代回执不能释放新资源。清理证明缺失时隔离池并上报，继续占用容量直至核销 |

对同一完成引用，仅允许内容、状态、后端、绑定及尝试完全相同的重放。Warp 保存执行回执和对数据层 Completion 的引用。Loom 负责业务提交。节点不能签发数据授权、修改原始完成记录或从执行成功推断任务质量。

路由有效期是激活上限之一。激活后使用当前阶段的能力与租约，在交接、续期和输出前本地复核。按批读取不可变策略快照，发布前核对撤销代次。跨时钟域扣除不确定性，不能由已过期的路由决定重新激活。

## 更改记录

- v0.24（2026-12-20）：补充分域激活、Prefill 交接、分阶段输出与设备回收证据，明确租约到期的处置。

- v0.23（2026-12-19）：增加 TachyAware RouteDecision 的 Activation 二次校验、NodeAgent 事实投影和 Data Layer Completion 边界。

- v0.22（2026-12-19）：新增 `/v1/capabilities` 只读 Provider 能力事实，明确执行开关、GPU 生命周期和 NodeAgent 仍处于关闭状态。

- v0.21（2026-12-19）：新增 `runtime-profile.v0.3.json` 的类型化 pattern，推理计划只能使用 `tachy-infer:infer-plan`，后端变体只能使用 `tachy-infer:backend-variant`。
- v0.19（2026-12-19）：增加 Warp 推理引用语法、摘要、属主和 kind 的执行硬门。

- v0.18（2026-12-19）：修正 v0.2 Runtime Profile Schema，使其与 Rust `RuntimeProfile` 完整往返，保留 v0.1 历史兼容边界。

- v0.10（2026-12-18）：加入 TachyInfer Adapter Registry 和五类推理框架 Provider 约束。
- v0.11（2026-12-18）：加入 DeviceMemoryPool 参考切片，固定设备内存租约的容量、租户、fencing 和回收边界。
- v0.12（2026-12-19）：增加 Warp Node Control API、NodeAgent 服务化边界、Runtime Image/Profile 分层和 M6/Spark Provider 接入路线。
- v0.13（2026-12-19）：增加 Data Layer `DataPerformanceCommitment` 的 Activation 重验证、Reservation 回退和 Completion 事实边界。
- v0.16（2026-12-19）：增加 Activation/Quantum 动态运行事实向 Loom 反馈的边界，明确 Warp 提供观测但不取得调度权威，并修正 RuntimeKind、ArtifactRef Schema 与推理契约引用边界。
- v0.17（2026-12-19）：保留 `runtime-profile.v0.1.json` 为历史兼容契约，新增 `runtime-profile.v0.2.json` 承载 Rust `RuntimeProfile` 对齐和推理引用条件门。

- v0.9（2026-12-18）：加入模型制品部署阶段、M6/Spark Provider 能力证明、`/usr/local/cuda/bin/nvcc` 探测和 Docker/NVIDIA Runtime 适配边界。

- v0.7（2026-12-18）：加入本机 NodeAgent 和 MockInferenceProvider 生命周期边界。
- v0.8（2026-12-18）：加入 Completion fencing、Provider revision、Profile layout drift 拒绝和 Capsule/Profile 校验边界。
- v0.6（2026-12-18）：补充 StateBinding 的请求租户、布局指纹和运行纪元发布前校验。
- v0.5（2026-12-18）：加入 `warp-core` 本机参考实现边界、fencing 校验和 Replay fallback。
- v0.4（2026-12-17）：补充 Tachy 生态核心原则的显式约束，并与数据安全、计算正确性和性能验证边界对齐。
- v0.3（2026-12-17）：补充 Web 控制台与模型控制接口边界，明确人工监督命令必须通过 Loom 策略、版本和 fencing 检查。
- v0.2（2026-12-16）：统一 Warp 曲率命名，增加 Warp Bubble、Warp Profile、Warp Capsule 和 Warp Factor 的对象边界，并完成目录重命名。
- v0.1（2026-12-15）：建立 Warp 执行容器的对象模型、Provider 边界、隔离模型、fencing 语义和首个验证范围。

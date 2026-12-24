# Warp Runtime 架构设计

> 文内版本 **v0.31**（2026-12-24）。
> 文档定位：AI 工厂的节点管理、资源隔离、执行交接与 Provider 生命周期设计。本文只描述 Warp 的职责，不替代 Tachy 数据层标准或 Loom 调度器设计。

## Console CLI 与联合预检

Warp 向 Console 提供 Provider 和执行能力事实。能力摘要必须明确区分 Profile 验证、租户绑定、环境纪元、Completion fencing 等已经有参考切片的安全边界，以及真实 GPU 生命周期、NodeAgent、Provider SDK、沙箱和跨节点迁移仍未接入的部分。`tachyctl` 不直接连接 Warp Provider，Console 的联合预检只消费带版本和来源的摘要。

Warp 的能力事实不能授予执行权限。真正的 Activation 必须继续经过 Loom 命令、Warp 本地硬约束、资源租约、fencing 和 Completion。任何能力缺失或环境纪元漂移都应进入拒绝或安全回退，不能为了性能比较而降级为“可用”。

## 0. 命名与对象关系

v0.3 Runtime Profile Schema 与 `warp-core::RuntimeProfile` 保持字段级一致，包含 `RequiredCapabilitiesContract`、`layout_fingerprint` 和 `environment_epoch`，并固定 `infer-plan` 与 `backend-variant` 的属主和 kind。v0.1 Schema 保留为历史兼容读取格式，v0.2 仅用于过渡读取，新发布的执行契约必须使用 v0.3。

## Tachy 生态核心原则

**数据安全和性能两手都要抓，两手都要硬，数据安全和性能在我们的生态系统中永远都是第一位重要的。**

按生态纪律 D-E38，数据安全与计算正确性是计算的基本前提。Tachy 相对同类系统的竞争优势，只能由同等约束下可复现的端到端性能和计算效率净收益证明。

按 D-E39，本组件以开源为目标，依照 Tachy Data Layer 公开契约与标准系统实现协作。介绍 TachyKV、TachyFS、TachyVec 和 Braid 时，对外仅说明产品形态、功能和公开标准接口。

按 D-E35、D-E40，对负载持续、少数热门模型长期驻留的专用 Token 生产池，优先设计由 Warp 直接管理裸金属节点的执行环境。兼容部署遵守外部资源分配。两条路径均按 D-E38 验证净收益，部署选择与实验见 §9。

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

### 1.5 已经有 Docker 和 Podman，为什么还需要 Warp Runtime？

Docker 或 Podman 可以承载常驻推理服务，容器内也可以[使用 GPU 和 RDMA](https://docs.nvidia.com/datacenter/cloud-native/gpu-operator/latest/gpu-operator-rdma.html)。热门模型连续运行数天时，一次启动的成本会摊到大量请求上。更值得测量的是每批请求反复出现的等待。例如，两张 GPU 都有空闲显存，但其中一张到网卡的链路正忙于其他传输。选错接收端，Decode 就可能要等更久才能读到 Prefill 的结果。

Warp 的设计目标是让 Loom 和 TachyAware 在分配和路由时知道哪些设备、内存和传输路径能一起使用，并在节点上兑现这个选择。Warp 将执行进程和缓冲绑定到获准的资源，按设备进度确认何时能交给下一项工作。若已有服务能同样及时地完成绑定和交接，增加一层管理的成本就需要单独核算。

以等待数据库查询的 Agent 为例，Loom 在阶段边界确定让出和恢复时机，数据层根据请求安排状态保留、卸载或报告重算需要。Warp 配合 Provider 确认最后一次设备访问和传输已经结束，清理后报告可用容量。恢复时，若依赖允许，执行资源准备可与状态取回重叠。Warp 把当前可见的合法状态交给引擎，引擎按计划补算。共享模型无需随每个任务卸载。工具自身运行的时间不能计作节省的 GPU 时间。

**与现有引擎比较。** 基线应保留常驻引擎的批处理、[原生前缀复用](https://docs.vllm.ai/en/latest/features/automatic_prefix_caching/)和可用的卸载能力。区分[整个引擎暂停](https://docs.vllm.ai/en/latest/features/sleep_mode/)与单个请求归还资源。若引擎已经及时复用空间、没有其他工作争用、工具很快返回，额外搬运和清理可能只会拖慢恢复。用[验证计划 D](VALIDATION.md)衡量实际转给其他工作的容量、恢复尾时延和每 GPU 小时成功任务数。

**部署取舍。** 专用池由 Warp NodeAgent 直接管理节点上的执行资源。接入已有平台时，可将适配器放在受信的节点代理内，也可独立部署。两种形态都保留唯一的本地执行写入口和发布前检查。若无增量收益，关闭额外的卸载和预取，允许已有引擎继续管理本地缓存。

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

Warp 的 `InferenceProvider` 计划通过 TachyInfer Adapter Registry 接入 vLLM、SGLang、TensorRT-LLM、TGI 和 DeepSpeed-FastGen。TachyInfer 与 Warp 分工并行。前者描述模型计算语义、增量执行和状态计划，验证后端兼容性与计划正确性。后者核对部署引用与实机条件，管理 Provider 生命周期。适配器按已签名的 `InferPlan`、`StateContract`、`BackendVariant` 和 `RuntimeProfile` 启动具体框架、提交请求、绑定状态、取消、执行检查点和收集 Completion。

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

Spark 可选用 Docker/NVIDIA Runtime 兼容适配器。采用该路径时，Warp NodeAgent 通过受控本地接口调用适配器，并把容器 ID、镜像摘要、GPU 请求、cgroup 和退出事实纳入 Activation 证据。控制台不连接 Docker socket。原生进程路径使用经验证的运行包和进程组，无需 Docker 守护进程。两者沿用相同的租约、fencing、资源结算和回滚语义。

模型激活必须经过健康、正确性和策略要求的测试。下载完成、缓存完成、预热完成、Canary 通过和正式激活是独立事实。失败时保留上一可用修订或进入隔离状态，不把部分制品或未验证 Provider 报告为可用。

## 6.2 节点怎样加入多机服务（目标协议）

一份模型实例或阶段服务可能需要多台机器共同运行。Loom 的 Cell 负责整组决定。每个 Warp 只占用本节点获准的资源，核验并报告本地参与者（rank）。组级接单条件叠加在 §3.1 的单次 Activation 上。部署进程运行、本代服务可接单、某次请求可消费数据各有独立的证据。

| 来自 Cell 的动作 | 节点须持有并验证的事实 | 返回的证据与约束 |
|---|---|---|
| 准备本代成员 | 当前权威任期、成员与拓扑修订、组租约、部署尝试及清单摘要、模型与阶段、两项推理引用、授权、设备分区、环境纪元、最早安全期限 | 按设备与分配代次排他保留。核实每个本地 rank 的峰值、网卡、通信路径和外层限制。回报本机实际准备的成员集，不能代签远端 |
| 接受组级提交 | 在当前任期内核实同一清单、同一次尝试的可恢复决定，且租约与资源仍有效 | 才可按计划激活。校验本代分片、建立通信组、验证互连与输出，分别报告就绪、失败或未知。节点不能独自开放跨机端点 |
| 接收一个 Quantum | 当前整组可服务证明、本机成员与设备代次、授权范围、本次尝试、数据和执行额度 | 只给出增量槽、KV 和时间窗。启动前再次验证本地状态，对外发布仍走 §10 的单次裁定 |
| 停发、撤销或排空 | 精确定位受影响的部署、成员、缓冲和尝试，阻止新访问与旧发布 | 逐项报告已停止、在途、已隔离、可复用、已交还的事实。模型部署结束与单个请求结束分别结算 |

节点保留可恢复的本地占用和决定记录。同一次尝试、同一动作、同一成员及同一内容的重放只返回原回执。身份相同而清单、额度或版本不同则拒绝。进程重启后先恢复隔离和占用，再核实原决定。未知结果不可当作已中止。期限届满停止使用，经过清理并核销后才允许再分配。旧任期或旧设备代次的迟到回执只供对账。

**故障演练。** 四节点共同承载一个模型。第四台准备失败，前三台不能进入可接单集合。若全组已提交但第四台没收到决定，先查询同一提交，不能另行创建一个竞争部署。若运行中丢失一个必需 rank，受影响的整组停发，撤销或围栏其发布权。在已知安全点排空通信与在途设备操作，无法证明退出就隔离。其余三台不会自动变成更小的通信组。另一份独立副本只有在自身授权与依赖仍有效时才能继续。

## 6.3 提前准备与真实消费分离

**Infer 提前理解计算，数据服务提前准备状态，Warp 提前准备执行环境，Loom 在真正需要做决定的时刻，完成尽可能少的决策。**

- **部署期**可以在合法分区内预热本代权重。**排队期**可以为获准的需求准备前缀或中间状态。每一块显存只有一个实际分配者。引擎管理的 KV 空闲页不能被 Warp 当作已归还给其他进程的显存。后台预取不得超越共享链路和 HBM 额度。
- 缓冲绑定关联需求版本、分片、布局、目标成员、注册与分配代次、数据租约和尝试。`Estimate`、`Reservation`、驻留提示和单个传输完成都不等于消费许可。真正使用前逐项核对本次必需数据已完整、可见、仍有权使用。多设备取最迟就绪的必要分片。无搬运也要验证本地可见性。
- 撤销先阻止新使用，核实异步复制、设备访问和引用退出后再注销映射、按域清理并递增代次。已提交但尚未结束的工作继续计量。释放增量槽不会自动卸载常驻权重，任务取消也不提前退还整组租约。
- 旁路记录准备发起、槽可用、各必需分片可见、首次合法执行、停发与可复用的时间点。区分时钟域、观测误差和缺测。以反序通知、旧成功迟到、分区撤销、缺失最后一片及注销失败验证上述边界。当前本机回执和模拟生命周期不能证明真实多机通信与设备清理。

**[D-E42 的接收条件](https://github.com/tachyos/tachy-ecosystem/blob/main/docs/book/ch02-原则与总体架构.md)（设计目标）。** Warp Bubble 表达执行封体。推理实例由同一部署的必需成员共同提供。按 Infer 给出的消费位置，分别确认每个成员的接收资源、可开算时刻和临读条件。
- 先核对后端、内存域、容量峰值、布局、通路、写入权限和同步方式。引擎占用与新增暂存不能重复分配。Connector 管理框架引用，Warp 验本次绑定。无合法接收位拒绝定向写入，可用已验证的本地路径。
- 暂存与解码槽独立时才允许先收后算。共用同一空间则把槽可用放在交接之前。跨卡直达后若还需重排或复制到本地页，必须等相应设备事件，分别报告实传、物化和等待。禁止凭发送完成或卡在线就开算。Warp 报容量和阻塞原因，引擎在获准变体内组批。

## 6.4 同一部署上的两个请求如何独立退出（设计目标）

以 A、B 两个获准请求共享一个常驻引擎为例。Warp 记录引擎绑定的物理设备和分区。引擎维护其池内的页、批次和访问依赖，按受支持的接口交付增量余量。Warp 不再把整池空闲页作为外部进程可分配的显存。若后端不能分别证明两个域的隔离，拒绝相应混用。

| 事件 | 节点立即执行 | 可归还的边界 |
|---|---|---|
| A 在排队期取消，复制已经提交 | 撤销 A 的新绑定，登记在途复制与目标代次 | 复制未终止时保留目标和注册。B 的槽与部署权重不受这次取消影响 |
| A、B 已在同一批次，A 撤权 | 停止 A 后续提交与发布，按引擎能力在安全点剔除。不能安全隔离时停止受影响整批 | 引擎确认最后读者离开后归还对应页。B 的成功回执不能替 A 证明结束 |
| 必需成员失联，随后同编号重启 | 停发并围栏旧组。核实在途执行、设备重置范围和原决定，向 Cell 分别报告各尝试 | 按真实清理范围逐项核销。进程号或设备序号相同不能继承旧组的就绪资格 |

工作停止、输出已确认和设备可再分配是三个独立事件。重启时先恢复待核销清单。找不到持久证据的资源保持隔离，直至取得匹配代次的排空与清理证明。该流程需与引擎实际的批次、同步和回收原语一起验证。

## 6.5 一次执行如何支持生产核算（D-E41，设计目标）

从物理成员到业务交付保留三层记录。按[生态核算设计](https://github.com/tachyos/tachy-ecosystem/blob/main/docs/TOKEN_FACTORY_ACCOUNTING.md)提供可追溯的运行事实。节点无需读取客户价格和采购合同。

| 粒度 | 节点给出的依据 | 消费方如何处理 |
|---|---|---|
| 设备与部署 | 物理设备和注册代次、组清单与租约、加载预热、保留、激活、停发、排空与清理区间 | 按原持有者核销。设备空闲、未清理与观测缺口分开。仅有忙时不能证明计费时长 |
| 批次和尝试 | 原 Run、阶段、执行尝试、批次成员、时间域、目标分片、可见区间、实际消费、重试和废弃传输 | 共享设备的占用按区间并集合并。每次实际传输和计算均保留，不能为每个读者复制一次成本 |
| 已发布结果 | 输出通道、经验证范围、提交回执及拒绝原因。另关联交付端确认、质量与时限 | 同一业务重试不能新增发布，迟到旧代只核对其原资源。设备完成本身不能证明合格交付 |

能耗另带采样点、设备代次、范围、单位及计数器连续性。复位、溢出或缺测区间需要标记，不跨代相减。无法拆分进程功耗时仅报告可证的设备或整机用量。聚合沿有界旁路输出，消费滞后显式标记缺口并允许重列，发布与租约审计继续按原约束执行。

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

v0.8 增加了 `warp-core` 本机 Rust 参考实现。它覆盖确定性 Activation 生命周期、activation/run epoch/attempt/fencing token 校验、Provider 能力和布局硬约束、StateBinding 发布分类、Replay fallback、NodeAgent、MockInferenceProvider、Completion fencing token、Provider 修订版本传播、RuntimeProfile 内部布局一致性、制品验证和 Warp Capsule 检查。当前还提供 `DeviceMemoryPool` 逻辑租约切片，验证容量、租户、fencing、过期回收和幂等释放，不暴露物理 GPU 指针。尚未实现集群节点代理守护服务、GPU 生命周期、沙箱、Provider SDK、跨节点迁移、真实数据面、Console API 或性能门。任何性能结论必须在同模型、同硬件、同轨迹、同质量与同服务等级的对照实验中形成。

四机试验的 [NodeAgent 工具](../tools/node_agent.py)在本机前台运行，分开观察计算进程和 nodev。按启动身份观察已有进程，只管理显式托管的子进程。环境失效后旧注册不能自行恢复。主机上的普通页、巨页、锁页、核、卡和端口预算由[共处检查](../crates/warp-core/src/provider/budget.rs)和[拓扑观测](../tools/observe_topology.py)交叉核对。进程运行与模型实际就绪分别取证。

[接收审查](../crates/warp-core/src/member/stage/receive/audit.rs)分开预留、到达、可见、读取和释放。在同一实例、rank 和状态组内，环境、进程、分配、注册的代次都要相符。最后读者退出、停止新增读取和传输终态共同约束释放。重试时按同时预留的字节核对同一登记的容量，未证实释放的占用仍然保留。采样只能查出矛盾，不能凭样本给真实设备归还缓冲。

## 9. 服务化与集群节点控制

服务端口遵循生态 `SERVICE_PORTS.md`，Warp Provider 默认使用 `7313`。控制面
端口不传输 GPU、KV 或模型数据。

`warp-core` 目前是单进程参考库。真实 Warp Runtime 需要增加 Node Control API、NodeAgent 守护进程、Provider 生命周期管理、Runtime Image/Profile Registry 客户端、设备资源控制、沙箱适配、健康检查、日志摘要、Completion 导出和故障恢复。它们必须复用现有 Activation、fencing、StateBinding、DeviceMemoryPool 和 Completion 契约。

Warp Node Control API 的执行写入只接受 Loom 下发的签名执行契约。Console 的运维意图经 §4.2 的命令路径进入 Loom。浏览器、模型和 Docker CLI 不能成为调用方。计划提供以下最小接口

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

NodeAgent 是节点上 Warp 执行域的唯一写入口。它负责把 Profile、Artifact、Provider、设备和资源契约绑定到 Activation，并按实际部署记录原生包摘要与进程组，或容器 ID 与镜像摘要。两者都记录设备事实、退出状态和资源结算。M6 可以使用原生 MLX/Metal/Core ML Provider，Spark 可以使用 CUDA/TensorRT/vLLM/SGLang Provider，接口和安全门保持一致。

Warp Profile 不是镜像。镜像或原生运行包是分发制品，Profile 是引用制品、模型、InferPlan、BackendVariant、设备、资源、状态、沙箱和回滚策略的不可变执行契约。Warp Bubble 是已激活的 Profile 实例。

### 9.1 专用生产池与兼容部署

专用池借鉴高性能计算集群直接管理节点的方式。目标是在裸金属上部署专用 TachyOS Linux，计划以 Ubuntu LTS 为基础。系统镜像、驱动组合、常驻 NodeAgent 和实际设备接管均待实现与实机验证。原生栈的设计要求是直接启动推理引擎进程，无需外部容器或推理服务编排器。引擎继续管理本实例的批处理和算子执行。

| 部署条件 | 节点资源边界 | Provider 生命周期 |
|---|---|---|
| 专用裸金属池 | 扣除操作系统、管理服务和数据服务保留量，登记可调度的设备、内存和 I/O 预算 | NodeAgent 按 Loom 授权启动、预热、复用、排空和停止原生进程组，必要时也可使用兼容容器 |
| 已有集群或外部调度器托管 | 只登记外部实际划拨的设备、配额、时间窗与隔离域，再与 Loom 授权和本机可用量取交集 | 只在划拨范围内管理获委托的实例。外部已托管的服务仅适配其允许的操作，不重复拉起、重启或分配 |
| 受限执行环境 | 按 §5 限定设备、文件、网络和凭据。无法验证隔离能力时拒绝运行 | 由获准的沙箱或微型虚拟机承载，禁止为获得直通性能而放宽隔离 |

节点归属与进程封装可以独立选择。接管已有节点前先停止旧管理方派发，排空并核销旧占用，再建立新的环境纪元和权属记录。回迁遵循同一顺序。仅切换部署配置不能转移在用设备的所有权。

### 9.2 从节点注册到执行交接

1. **注册与探测。** 运维侧固定内核、驱动、固件和运行库组合。NodeAgent 注册节点身份与环境纪元，探测 CPU、NUMA 内存、GPU、网卡和 NVMe 的连接拓扑，分别验证具体端点、方向和缓冲类型可用的 RDMA 或本地 I/O 路径。驱动已加载只能证明软件存在。向 Loom 和 TachyAware 分别上报能力、当前余量及样本时效。
2. **绑定与隔离。** 按 Loom 下发的资源契约核对本地占用。通过 CPU 集合、内存节点策略和 cgroup 限制工作进程，按设备能力和隔离要求划分 GPU、显存、网卡队列和存储预算。普通进程内存上限不能证明显存隔离。硬隔离要求无法满足时改选获准的独占资源或拒绝。预热后核实实际亲和性、分配与路径，偏差上报。
3. **常驻与交接。** 按模型实例单独记录权重、引擎工作区等常驻资源。请求按 Quantum 计入增量占用，避免反复计入共享权重。以跨节点 Prefill 和 Decode 为例，若计划允许，可在源端计算期间准备目标端本地缓冲与注册。数据层安排传输。Warp 按 §10 核对实际 Completion、分片覆盖及消费者可见性后才允许 Decode。提前占用的容量、失败重试和回收等待都计入成本。控制面无需逐 Token 往返。
4. **排空与换版。** 先停止接收新请求，在安全点完成、迁出可恢复状态或取消存量工作。按 §10 核销设备和在飞引用，再回收进程组、更新驱动或更换制品。环境改变后重新探测，以新纪元和匹配的 Profile 重新预热、验收。回滚旧版本也必须重新确认能力，不能复活旧租约。

### 9.3 失败与恢复

控制面失联时，节点只能在现有租约、外部划拨和策略允许的最短有效期内继续已授权工作。任一权限被撤销即停止相关派发与发布，围栏旧尝试并排空。NodeAgent 重启后须先对账存活的进程、设备占用、传输和租约，无法证明已释放的资源保持隔离并占用容量。外部平台回收设备时，Warp 停止将其列入可分配集合，向资源所有方报告未核销的引用。

GPU 重置、设备拓扑或驱动变更使相关能力证据失效。RDMA 或 NVMe 路径失效时，先停止关联的新绑定，隔离仍可能被访问的缓冲。由数据层按已批准的计划处理回退，重新验证预算、隔离、绑定和完成证据。没有获准路径或无法兑现 §7.1 的预留时，拒绝继续并交还 Loom 重排。旧回执只用于核销对应的旧尝试。

### 9.4 原生部署的可证伪实验

先按[验证计划 E](VALIDATION.md)在无 Docker 守护进程、无 Kubernetes API 的干净节点验证安装、升级、排空、故障恢复与证据导出。再按验证计划 D 固定硬件、系统与驱动版本、模型、精度、引擎版本、并行拓扑、请求轨迹、租户隔离和质量要求。对照组保留调优后的常驻引擎、批处理、缓存、亲和性及可用的设备直通能力。分别报告冷启动、长时间稳态和故障恢复。

| 待验证判断 | 对照与观测 | 否定或收窄判断的条件 |
|---|---|---|
| 原生进程减少部署损耗 | 同一引擎和节点策略下比较原生进程与调优的 Docker 或 Podman。保持实际数据路径一致，分别测预热、换版停机和稳态吞吐 | 若仅启动时间缩短，收益按实际换版频率摊销，不能据此宣称稳态提速 |
| 节点绑定减少反复等待 | 以调优的原生常驻服务为基线，分别测仅接入 Warp、仅开启拓扑感知绑定、仅提前准备接收端及两者联合。区分同一 NUMA 节点、跨 NUMA 节点与 I/O 争用 | 若调整已有服务即可追平，收益归于该配置。若提前预留挤占其他工作或传输已被完全隐藏，关闭无益动作 |
| 回收可提高整池产出 | 在有排队工作和无争用两组中，与引擎自行回收比较。注入取消、租约撤销、设备重置及迟到完成，记录最后访问、清理确认和其他工作实际取得资源的时间 | 引擎内可复用的块、可交给其他进程的显存和设备空闲分别记录。若只增加逻辑余额或未提高合格产出，该主张不成立 |

以每 GPU 小时通过质量验收且满足服务等级的有效输出 Token 数为主指标，同时报告各租户首 Token 与后续 Token 时延的 P99、交接等待、搬运字节、CPU 时间与能耗。把空转、预留、失败、拒绝、回退和恢复纳入同一观察窗口，重复试验并报告波动。隔离或正确性失败的方案直接淘汰。相同约束下没有可复现的端到端净收益，就保留较简单的已验证路径。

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

- v0.31（2026-12-24）　明确本机监督、逐 NUMA 预算、接收与同一登记多笔预留的核对边界。
- v0.30（2026-12-23）　按 D-E42 明确接收位置、增量容量、解码可算和真实可见的先后关系。
- v0.29（2026-12-22）　细化成员持有、共享批次、能耗与发布回执的归属和断流处理。
- v0.28（2026-12-22）　细化组成员、引擎批次与请求分别结束时的资源所有权及重启核对顺序。
- v0.27（2026-12-22）　细化多机常驻部署的节点准备、提交与接单条件，增加故障隔离、回收和预取证据要求。
- v0.26（2026-12-21）：按 D-E35、D-E38、D-E40 明确专用 Token 池的原生节点管理、兼容部署权限、常驻 Provider 交接、故障核销与分组实机对照。

- v0.25（2026-12-20）：按 D-E38、D-E39 增加节点资源交接与常驻推理服务对照，明确可选部署和性能证据边界。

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

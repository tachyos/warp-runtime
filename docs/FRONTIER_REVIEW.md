# Warp 外部前沿审阅

> 文内版本 **v0.4**（2026-12-16）。本文件记录截至 2026-12-15 的公开资料与采用判断，不把第三方能力写成 Warp 已实现能力。

## 1. 命名语义


## Tachy 生态核心原则

**数据安全和性能两手都要抓，两手都要硬，数据安全和性能在我们的生态系统中永远都是第一位重要的。**

所有设计、实现和性能优化都必须先保持数据身份、权限、完整性、隔离、计算正确性、回退和审计，再在相同安全边界内追求性能。不得以性能收益换取数据泄露、错误计算、权限扩大、不可审计副作用或未经验证的正确性。

Warp 对应“曲率”。Warp Bubble 是节点内受保护的执行域，Warp Factor 由 Loom 计算并带有环境纪元、校准来源和过期时间。

## 2. 观察到的前沿

### 2.1 推理服务从副本扩展到阶段与状态扩展

NVIDIA Dynamo 将多节点推理、Prefill／Decode 解耦、KV 感知路由和分层缓存放在同一分布式服务框架中，并明确允许只采用部分组件。[Dynamo 产品页](https://www.nvidia.com/en-us/ai/dynamo/)指出它可以在不同 GPU 间拆分推理阶段、按请求路由并将 GPU 内存扩展到更便宜的存储层。[Dynamo 解耦文档](https://docs.nvidia.com/dynamo/dev/knowledge-base/modular-components/backends/disaggregation)进一步把 Prefill 和 Decode 分给不同 Worker，通过 RDMA 传输 KV，并保留引擎适配差异。

PyTorch 与 vLLM 的公开材料把 Prefill／Decode 解耦描述为规模化延迟和吞吐优化的重要方向，并报告 Meta 内部系统已使用相关路径。[PyTorch 与 vLLM 资料](https://pytorch.org/blog/disaggregated-inference-at-scale-with-pytorch-vllm/)

**Warp 采用判断**

- InferenceProvider 必须能表达 Prefill Worker、Decode Worker、KV transfer 和阶段级取消
- ExecutionQuantum 可以覆盖一次 Prefill 或一段 Decode，但不逐 Token 经过 Loom
- StateBinding 必须区分 GPU、主机、远端和存储层的命中与 Miss
- 传输实际执行仍委托 Tachy Connector、Exec 和 Provider，不在 Warp 复制 NIXL、RDMA 或后端一致性

### 2.2 路由和资源管理都在走状态感知

Ray Serve LLM 以 Deployment、Replica 和 placement group 组织多节点推理，支持 Prefill／Decode 解耦、数据并行注意力、专家并行和自定义缓存感知路由。[Ray Serve LLM 架构](https://docs.ray.io/en/latest/serve/llm/architecture/overview.html)同时强调把基础设施放置与应用路由分开。

Kubernetes Gateway API Inference Extension 已把 KV Cache 和请求成本感知路由作为生成式推理的优化方向。[Kubernetes 推理扩展](https://kubernetes.io/blog/2025/06/05/introducing-gateway-api-inference-extension/)

**Warp 采用判断**

Warp 只接受 Loom 发放的运行租约与路由结论。它可以提供本地健康、能力和实际数据路径事实，但不在节点内维护第二个全局调度器。路由输入必须带模型修订、布局指纹、环境纪元和租约过期时间。

### 1.3 通用 GPU 队列正在成熟，但仍以 Kubernetes 为中心

Kueue 把配额、公平共享、资源风味可替代、抢占、部分准入、拓扑感知和多集群派发纳入 Kubernetes 原生队列，并刻意不重复 Kubernetes 的节点调度和生命周期组件。[Kueue 概览](https://kueue.sigs.k8s.io/docs/overview/)

**Warp 采用判断**

Warp 不复制 Kueue 的通用队列接口。它采用其可迁移的原则

- 资源合同需要显式表达异构资源和拓扑
- 公平性单位要从单个请求提升为根 AgentRun 或 InferenceRun
- 抢占必须落在安全点，并把恢复成本纳入排序
- 资源租约和有效产出要分开核算

### 2.4 Agent 运行时把耐久执行和工具安全放在中心

Temporal 的 AI 文档把崩溃恢复、多日人工等待、事件历史、任务队列优先级与公平和长时间训练列为 Durable Execution 的典型场景。[Temporal Durable AI](https://docs.temporal.io/ai)

Firecracker 把安全多租户微型虚拟机作为独立运行时能力。[Firecracker](https://firecracker-microvm.github.io/)

Wasmtime 提供 WebAssembly、WASI 和 Component Model 的独立运行时。[Wasmtime 介绍](https://docs.wasmtime.dev/introduction.html)

Microsoft 的 Wassette 文章把 Wasm 组件作为 AI Agent 工具，并强调第三方工具需要强隔离和紧资源控制。[Wassette](https://opensource.microsoft.com/blog/2025/08/06/introducing-wassette-webassembly-based-tools-for-ai-agents/)

**Warp 采用判断**

Warp 采用 Run Journal、Continuation、ToolRun 和副作用意图协议的组合。Wasm 与微型虚拟机是两种 Provider 适配，不把任何一种隔离技术写成安全充分条件。工具能力、网络出口、短期凭据和人工确认仍由策略执行点控制。

### 2.5 新的协议带来新的供应链风险

Model Context Protocol 已形成工具和上下文接入规范，但工具输出、检索内容和网页内容可能携带提示注入。浏览器侧的安全建议也明确要求把工具描述和网页内容视为不可信输入。[MCP 入门](https://modelcontextprotocol.io/introduction)，[Chrome WebMCP 安全建议](https://developer.chrome.google.cn/docs/agents/security?hl=en)

**Warp 采用判断**

MCP 只能作为 ToolRuntimeProvider 的接入协议之一。MCP 描述或模型文本不能直接取得文件、网络、密钥、GPU 或外部副作用权限。每次工具执行都重新校验 CapabilityGrant、输入版本、租户和出口策略。

## 3. 对 Warp 的设计结论

1. 容器层要绑定状态、租约和完成语义，不能只封装进程。
2. 容器层要做节点执行和隔离，调度层要做全局准入和公平，数据层要做数据计划，三者不共享隐式权威。
3. Prefill／Decode 和 KV 感知路由应当通过 Provider 与数据合同接入，而不是进入 Warp 核心算法。
4. 工具隔离应当支持多级后端，并把侧信道、提示注入和授权滥用纳入威胁模型。
5. 所有第三方能力都要以一致性测试验证，产品描述只写通过验证的能力。

## 4. 未解决问题

- GPU 共享和微型虚拟机之间的隔离边界仍依赖硬件和驱动能力
- 异构 GPU 的同步、取消和恢复能力需要逐 Provider 建矩阵
- Prefill／Decode 的传输协议、KV 布局和版本兼容不应由 Warp 私自统一
- Wasm Component Model 的异步、网络和设备访问能力需要在真实工具负载上验证
- Agent 的工具不确定结果不能通过运行时单方面解决，需要外部系统提供查询和补偿语义

## 更改记录

- v0.4（2026-12-17）：补充 Tachy 生态核心原则的显式约束，并与数据安全、计算正确性和性能验证边界对齐。
- v0.3（2026-12-16）：统一 Warp 曲率命名并加入 Warp Bubble 与 Warp Factor 边界。

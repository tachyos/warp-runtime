# Warp 分域执行与资源回收开发计划

> 文内版本 **v0.1**（2026-12-20）。

**数据安全和性能两手都要抓，两手都要硬，数据安全和性能在我们的生态系统中永远都是第一位重要的。**

本计划承接 [生态备忘录](https://github.com/tachyos/tachy-ecosystem/blob/main/docs/memo/INFERENCE_CORRECTNESS_AND_TENANCY/INFERENCE_CORRECTNESS_AND_TENANCY_MEMO.md)和[联合计划](https://github.com/tachyos/tachy-ecosystem/blob/main/docs/memo/AI_FACTORY_RUNTIME_ORCHESTRATION/JOINT_DEVELOPMENT_PLAN.md) 的 A 线，补充[节点架构](ARCHITECTURE.md)。已有参考切片不作设备级证明。各项在证据齐全前均标待验。

| 工作项 | 改造入口与联合依赖 | 必须通过的反例 |
|---|---|---|
| WR1 · CT0/2 | `crates/warp-core/src/lib.rs` 的 `RoutedActivationRequest::validate_at` 及 Loom 的 `warp_adapter`。现有非空检查和租户、节点匹配之外，增加经独立认证的命名空间、策略与期限比对。路由环境标识与节点数值纪元显式绑定 | CT-T04、05。非空错误域、替换端点和计划、撤权、错误受众、时钟边界和旧围栏均无法启动 Provider |
| WR2 · CT1/2 | 连接 Exec、Connector 的绑定和完成证据。按 Prefill 尝试与 Activation 绑定后才交给 Decode，区分同节点生产回执与跨池同步 | CT-T01–03、06。缺层、错序、错误长度、拒绝后旧成功、同步晚于取消均无 Decode。部分状态只消费核准区间 |
| WR3 · CT2 | 按 Infer 变体验证目标输出与草稿。工具出口执行独立授权与幂等检查。隔离待验状态和每个流的已提交边界 | CT-T07、10。错误草稿、过期委托、禁止工具和迟到评价均不得改写已提交事实。整段审查模式不提前发首个 Token |
| WR4 · CT2/4 | 扩展 `DeviceMemoryPool` 的逻辑租约至清理状态和代次验证，接入独立 NodeAgent 证据。先固定假时钟与故障注入，再分别接入 Metal、CUDA | CT-T06、08、11、12。取消、进程退出、双释放、设备重置、撤权和断连不可早复用。证据不足必须隔离并保持占账 |
| WR5 · CT5 | CT4 十一项通过后，按设备、隔离等级与租户分开测量激活、绑定、清理、隔离等待、峰值内存、GPU 空转、首 Token 与有效产出 | 固定设备与请求轨迹，对比启停优化的成本和尾部干扰。证据不充分维持安全基线，失败先围栏再回收 |

每步保存激活、尝试和代次的前后状态，记录拒绝与无输出断言、资源余额和回滚。Mac 与 Spark 分别报告支持、未测与不支持，不能相互替代。

## 更改记录

- v0.1（2026-12-20）：建立激活、交接、输出、资源回收与分设备验证计划。

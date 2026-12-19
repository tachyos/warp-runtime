# Warp Runtime 端口规范

> 默认 Provider 控制端口：`7313`。端口号不得包含数字 `4`。

Warp 的控制端口只接受经过 Loom 或 Console 策略批准的签名执行契约。GPU
句柄、显存指针、RDMA QP、KV 队列和模型数据不能通过该端口传输。Provider
数据面应使用本机 IPC、厂商 API 或专门的数据通道。

| 服务 | 默认端口 | 传输 | 用途 |
|---|---:|---|---|
| Warp Provider API | 7313 | HTTP/HTTPS | 能力、Profile、Activation 和 Completion 控制 |

端口由 `WARP_PORT` 覆盖，绑定地址由 `WARP_BIND` 覆盖。生产环境必须启用
mTLS、fencing、幂等键和租户隔离。

本机参考 Provider 提供 `GET /healthz`、`GET /v1/capabilities` 和
`POST /v1/profiles/validate`。它只验证 Profile 契约，不启动 GPU 工作负载。

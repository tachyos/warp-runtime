# Implementation boundary

The first local implementation slice is `warp-core`. It provides deterministic in-memory lifecycle, provider capability validation, StateBinding publication checks, execution-plan Replay fallback, and fencing checks. It intentionally does not claim GPU, NIC, NVMe, sandbox, or distributed-provider support.

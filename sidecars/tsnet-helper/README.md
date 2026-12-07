# lanvox-tsnet Helper Sidecar

轻量级 Go Sidecar，用于在 **模式 B（Tailscale 引擎）** 下运行纯用户态 `tailscale.com/tsnet` 协议栈（免安装官方客户端、免管理员权限、不修改系统路由表），并通过本地 Loopback / Named Pipe 向 Rust 核心进程桥接信令与媒体数据包。

## 构建（Phase 3 接入 `tailscale.com/tsnet` 后）
```powershell
go mod tidy
go build -ldflags="-s -w" -o lanvox-tsnet.exe .
```

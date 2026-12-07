# lanvox-tsnet Helper

真实 `tailscale.com/tsnet` 用户态 sidecar。默认在 `127.0.0.1:19444` 接受 Rust 控制连接；不创建 TUN、不修改系统路由。Tailscale/Headscale 控制服务器及其授权仍须可用，房间邀请码不会替代 Tailnet 登录权限。

## 构建与启动

锁定 Go **1.27.4** 和 Tailscale **v1.106.4**，`go.sum` 纳入源码管理。Windows 示例：

```powershell
go mod download
go test -p 2 ./...
go build -p 2 -trimpath -o lanvox-tsnet.exe .
# 在当前进程环境设置 TS_AUTHKEY（不要提交、打印或放在命令行参数中）。
./lanvox-tsnet.exe -ipc 127.0.0.1:19444
# Headscale 可额外指定：-control-url https://headscale.example
```

也可用已授权的持久状态启动。首次无密钥时，连接最多等待 30 秒；若未完成授权，请显式设置 `TS_AUTHKEY`，或在控制服务器中批准该节点后重试。通用错误会进入引擎日志，因此 helper 不把认证密钥、登录 URL 或原始后端错误放入响应或日志。停止客户端连接会停止该房间的 tsnet、通知订阅和全部媒体桥，持久的节点状态继续保留，以便下次启动复用。默认状态目录为系统用户配置目录下的 `LanVox/tsnet/<room_id>`，可通过 `-state-dir` 显式更改；应按凭证保护该目录。

当前由用户或打包启动器显式启动 helper。客户端找不到 loopback 服务、服务未登录、控制 URL 无效、端口重复绑定等情况会返回明确错误；不会以伪造节点或宿主 localhost UDP 代替 Tailnet 连接。

每个活动房间建立独立 tsnet 节点，hostname 带完整随机 room ID。发现只包含同房 hostname 前缀、真实在线且持有 Tailnet 地址的节点；ID 来自 Tailscale StableNodeID。路径状态来自真实 `Status`，未知 RTT 为 0；同时订阅 `WatchIPNBus` 并定时刷新。媒体会话仍由 LanVox 房间 PSK 认证和互钉证书 QUIC 保护。

hostname 前缀用于发现筛选，不是密码学房间授权：有权限加入同一 Tailnet 的节点可自选 hostname，实际房间身份必须由应用层 PSK/证书验证。Tailnet ACL 仍由控制端管理。媒体桥在收、发两个方向核对当前快照中的节点 IP，允许该 IP 上的任意非零 UDP 端口以支持临时 QUIC socket。节点离线、退出或 IP 变化后，旧 IP 在下一次成功通知刷新或 2 秒轮询时移除；查询失败会清空允许列表，已有桥随后不再转发该节点数据。这个刷新窗口不替代端到端认证。

## IPC v1

控制 TCP 使用 UTF-8 newline JSON，一问一答，单行上限 64 KiB：

- `connect { room_id, room_name, control_url? }` → `connected { peer_id, virtual_addr, listen_urls, datagram_token }`。只在 tsnet 真正达到 Running 且取得节点身份后成功。
- `peers` → `peer_list { peers }`；字段与 Rust `PeerNodeInfo` 一致。
- `disconnect` → `disconnected`；关闭 TCP 同样清理该房间资源。
- 任意失败 → `error { message }`。

媒体使用另一个到同 IPC 地址的 TCP 连接，先发送一行 `bind_datagram { token, local_port }`；token 为控制握手生成的 256-bit 本地能力，不写入日志。返回 `datagram_bound { virtual_addr }` 后，切换为二进制帧：

```text
u32 big-endian body_len
u8 version = 1
u8 family = 4 | 6
u16 big-endian port
u8[4 | 16] address
u8[] unmodified UDP datagram
```

客户端发送时 address 是远端；helper 返回时 address 是来源。最大 UDP payload 为 65,507 字节，长度在分配前验证；目标和来源须为当前房间真实节点的地址。每个桥直接调用 `tsnet.Server.ListenPacket`，不绑定 Tailnet 地址到宿主网络栈。控制连接结束会使所有桥失效，阻塞中的接收也退出。

来源或目标不在当前节点 IP 允许列表时，仅丢弃该数据报；节点离线或地址更新不会关闭其他节点共用的媒体桥。二进制帧格式、长度或地址编码非法时关闭当前桥。Rust 端取消尚未读到任何帧字节的空闲接收可安全重用 socket；取消半帧操作会使当前 socket 失效，同房间其他 socket 继续工作。控制连接断开才广播关闭整个房间的媒体 socket。

资源上限：32 个 IPC 连接、8 个房间、每房 8 个媒体 socket。控制与媒体分开，媒体阻塞不会阻塞 peer 状态请求。

## 验证边界与参考

协议测试使用 loopback UDP/TCP，不依赖真实 Tailnet，覆盖二进制布局、长度限制、非法地址、双向转发、断开清理、失效 token 与真实状态筛选。实际双设备登录、Headscale ACL、DERP 回退和网络切换需要另行真机验收。

官方源码参考（锁定版本）：

- [tsnet Server / Up / ListenPacket](https://github.com/tailscale/tailscale/blob/v1.106.4/tsnet/tsnet.go)
- [LocalClient Status / WatchIPNBus](https://github.com/tailscale/tailscale/blob/v1.106.4/client/local/local.go)
- [真实节点和路径状态字段](https://github.com/tailscale/tailscale/blob/v1.106.4/ipn/ipnstate/ipnstate.go)

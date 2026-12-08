# Docker 用户态认证中继（LVSF v2）

更新日期：2026-12-08。阶段 5 已接通认证数据包中继与现有客户端链路；IPv4/IPv6 本机双 engine 音视频门槛通过后，生产适配器入口已开放。集中验证证据见实施台账。真实外网、Windows↔Android、手机后台及跨运营商 IPv6 尚未验收。

## 当前链路

LVSF v2 位于 `NetworkAdapter` / `AsyncDatagramSocket` 下方。服务端校验房间凭据、来源、成员映射及序列后，向指定接收者单播内层 UDP 数据。客户端继续使用客户端之间的 pinned QUIC、QUIC 控制流及 Datagram 音视频；无媒体时的成员状态同步也复用同一适配器。

```text
客户端 A：成员同步 / pinned QUIC / 音视频
                    │ 逻辑 UDP
              LVSF v2 客户端
                    │ 认证外层 UDP
           LVSF v2 服务端：按房间单播
                    │ 认证外层 UDP
              LVSF v2 客户端
                    │ 逻辑 UDP
客户端 B：成员同步 / pinned QUIC / 音视频
```

服务端不终止内层 QUIC，也不解析、解码或重新编码音视频。当前仍按客户端 Mesh 关系建立连接；中继不会把同一视频自动变成一推多发。codec SFU、simulcast 选层、服务端 NACK 缓存、SuperNode 转发及 EasyTier 失败后的自动切换仍是后续目标。

`DockerDirectAdapter` 名称为兼容已有调用保留，当前实现是 v2 中继。虚拟 IPv4 仅用于进程内逻辑 socket：不建立 TUN，不安装系统路由，不向同房成员开放宿主机端口。

## 服务端配置

基础 `deploy/docker-compose.yml` 仅默认开放 HTTP 控制面。启用 v2 需要显式叠加 `deploy/docker-compose.relay.yml`：

```powershell
$env:LANVOX_SERVER_URL = "https://lanvox.example.net"
$env:LANVOX_RELAY_V2_ENDPOINT = "relay.example.net:5001"
docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.relay.yml up -d --build
```

替换为客户端实际能访问的域名、HTTP 地址和 UDP 端口。该命令展示部署配置，不能代替本阶段镜像与外网验收记录。Compose overlay 默认把宿主机 UDP 5001 映射到容器 UDP 5001；自定义 `LANVOX_RELAY_PORT` 后，endpoint 必须使用对应的公开端口。

需要在宿主 IPv6 地址发布中继 UDP 时，可改用独立的 `deploy/docker-compose.relay-ipv6.yml`，不要同时叠加 IPv4 overlay。该配置把 v2 socket 绑定到容器 `[::]:5001`，仅在宿主 IPv6 地址发布该 UDP 端口，并要求提供一个可供 Docker bridge 使用的未占用 `/64`：

```powershell
$env:LANVOX_SERVER_URL = "https://lanvox.example.net"
$env:LANVOX_RELAY_V2_ENDPOINT = "[2001:db8::10]:5001"
$env:LANVOX_DOCKER_IPV6_SUBNET = "fd42:1234:5678:1::/64"
docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.relay-ipv6.yml up -d --build
```

将示例公网地址替换为服务器实际可达的 IPv6，并选择不与主机、VPC 或其它 Docker 网络冲突的 `/64`。此 overlay 只限定中继 UDP 的宿主发布地址族；HTTP 仍继承基础配置的 IPv4 监听，Docker bridge 也保留 IPv4。Docker Engine、主机路由、云平台端口映射及 UDP 防火墙必须支持 IPv6。部署时 Docker 会创建 bridge、IPAM 和端口转发／隔离规则，但不会替你配置公网路由或云安全组。应检查 Docker 实际使用的防火墙链及 nftables 规则，不能仅凭 UFW INPUT 放行判断可达；`/healthz` 只检查 HTTP 控制面。当前容器内 v2 listener 不会将 HTTP IPv6 Assist hints 当作中继地址。

直接运行服务端时，可使用以下配对参数；HTTP 与中继是两个独立监听：

```text
lanvox-server serve --bind-addr 0.0.0.0:19443 --server-url https://lanvox.example.net --relay-v2-bind 0.0.0.0:5001 --relay-v2-endpoint relay.example.net:5001
```

| 设置 | 含义 |
| --- | --- |
| `--relay-v2-bind` / `LANVOX_RELAY_V2_BIND` | 服务端实际 UDP 监听地址，例如 `0.0.0.0:5001` 或 `[::]:5001` |
| `--relay-v2-endpoint` / `LANVOX_RELAY_V2_ENDPOINT` | 写入新 Docker 房票、供客户端连接的公开 `host:port` 或 `[IPv6]:port` |
| `--bind-addr` / `LANVOX_BIND_ADDR` | HTTP 控制面监听地址，默认 TCP 19443 |
| `--server-url` / `LANVOX_SERVER_URL` | 客户端使用的公开 HTTP(S) API 地址，与 UDP endpoint 分开配置 |

v2 的 bind 与 endpoint 必须同时配置或同时留空，且不得与旧 v1 使用同一 UDP 监听。把 `0.0.0.0`、`[::]`、容器内部地址或错误映射端口作为公开 endpoint 会导致连接失败。HTTP 反向代理需要独立配置 UDP 转发，普通 HTTPS 代理不能承载该数据面。`/healthz` 只验证 HTTP 服务存活，不能证明 UDP、房间授权或媒体通信可用。

IPv6 直连可使用 `[公网IPv6]:5001`；服务端、容器运行时、宿主机 UDP 映射及外部路由均须支持对应地址族。默认 Compose 中的 IPv4 容器监听不能据此宣称所有主机都有 IPv6 入站能力，需按部署环境验收。运行原生二进制时可显式使用 `[::]:5001`，IPv4 共存行为仍取决于系统的双栈 socket 设置。

## 房票必须先在服务端预置

1. 配置 v2 并启动 HTTP 服务和 UDP listener。
2. 客户端登录该自建服务器，通过服务器房间功能创建 Docker 房间；也可使用已认证的 `POST /api/v1/rooms`。
3. 服务端持久化房票和房间记录，发布对应中继授权后，向客户端返回房票。
4. 其他客户端使用该服务器返回的房票加入。客户端必须收到匹配的 JoinAck 和完整成员快照才算连接成功。

客户端本地随机创建的 Docker 房票不会自动注册到中继。`lanvox-server invite --mode docker` 因此明确拒绝；EasyTier 等其他模式的离线邀请继续按原路径使用。

服务端从持久化 HTTP 状态读取 Docker 票据，只为 `sfu_addr` 与当前显式 v2 endpoint **精确匹配**的记录安装授权。旧记录继续保留控制面数据，但不会静默迁移旧 v1 房票或把任意存量房票提升为 v2 授权。调整 endpoint 后，应通过受支持的房间管理流程生成对应新房票，不能只修改客户端地址期待旧票自动迁移。

最多预置 256 个房间，每房最多 64 个在线中继客户端，并受房间 `max_members` 进一步限制；当前 HTTP 接口允许的最大值为 50。容量不足明确拒绝，不踢出健康成员。房间删除、移出授权集合或实际凭据轮换会使旧授权失效；监听重启会更新 epoch，客户端需要重新入房。

HTTP 成员列表与 UDP 在线成员是不同状态。持有共享房票即可尝试中继入房；HTTP 中移除一个账户不能收回它已经知道的房间共享密钥。个体数据面撤权仍需凭据轮换机制或后续独立的成员授权协议。

## 认证与信任边界

每个外层报文使用独立 HKDF 域派生的 HMAC-SHA256，覆盖完整头、路由字段和 payload。Join 使用随机 nonce；服务端返回绑定实际来源 IP、端口、房间、epoch、客户端 ID、nonce 与 5 秒有效期的 cookie。验证 JoinConfirm 后才分配在线成员和虚拟地址。重复有效确认不会清空已有序列窗口。

已连接报文还要求准确来源绑定、有效时间戳和防重放窗口。时间戳允许本地时钟相差不超过 30 秒，因此部署双方需要合理校时。控制与数据各有独立序列和 4096 位乱序窗口；过旧或重复报文丢弃，超过窗口的巨大前跳使当前会话失效，要求重新入房。退役 nonce 至少保留 60,001 毫秒，避免旧报文重新建立已离开的会话。

外层 HMAC 提供认证，不能替代内层加密。内层沿用已有客户端 QUIC TLS 与成员状态挑战／证书 pin 绑定。服务端保存的房票含共享 PSK，服务端和其他持票者都可以派生同房认证材料、伪造同房公告或状态；当前设计不能保证抵抗恶意持 PSK 服务端的身份冒充。不要将本实现描述为对服务端完全不信任的身份体系。

v2 没有服务端终止的 TLS，`sfu_cert_sha256` 必须为 `None`；客户端遇到 `Some` 明确返回不支持的证书要求，不会静默忽略 pin。这里的字段与客户端之间的 QUIC pin、HTTP HTTPS 证书校验是不同机制。

不得记录完整房票、共享密钥、relay root、cookie、nonce、MAC 或认证报文。排障记录错误类别、时间及必要计数即可。

## 地址、端口与资源边界

| 项目 | 当前行为 |
| --- | --- |
| 真实网络 | 一个到指定中继的 UDP socket，可使用 IPv4 或 IPv6 |
| 虚拟地址 | 每房间 epoch 内单调分配 `100.64.0.1` 至 `100.127.255.254`，离开后不复用；不同房间可重复 |
| peer ID | 每次连接独立随机客户端 ID，编码为 `dk-` 加 32 个十六进制字符，不伪造中继成员 |
| 逻辑端口 | 19443 承载 QUIC 媒体及可靠控制，19444 承载无媒体成员同步；port 0 和其他自定义端口明确不支持 |
| 内层 UDP | 1～1200 字节，保留 QUIC Initial 所需大小 |
| 外层 UDP | 最多 1232 字节；数据固定开销 144 字节，1200 字节内层分为 1088＋112 两片 |
| 客户端分片 | 最多 32 个未完成数据报、250 毫秒 TTL；每来源／端口保留最近 256 个完成 ID |
| 快照 | 每页最多 32 成员，最多两页，完整后才原子安装；不完整快照 2 秒过期 |
| 队列 | 总出站上限 512 个外层包，其中控制容量保留 32；每个逻辑接收队列最多 256 个完整内层包 |
| 服务端限流 | 每发送者 2 MiB/s、4096 数据包/s；每房间 8 MiB/s、16384 数据包/s，另有控制／bootstrap 限额；达到限制会丢包 |

1232 字节外层 UDP 在无额外扩展头的 IPv6 最小 1280 MTU 下可容纳；叠加隧道或更小有效路径预算仍可能丢包。任一分片丢失会丢弃该内层数据报；可靠 QUIC 数据由 QUIC 自身恢复，中继不重发媒体。

域名只接受 `host:port`，数字 IPv6 必须写为 `[IPv6]:port`；拒绝 scheme、userinfo、路径、零端口和 scoped IPv6。DNS、bind、Cookie 探测、Confirm、ACK 与完整成员快照共用总计 5 秒连接预算。只考察 DNS 前 32 项，再过滤、去重并按 IPv6／IPv4 交替探测；同地址族的后续地址也可继续。非末候选的 Cookie 探测窗口为 600 毫秒，单候选／最后候选保留全局剩余时间。所有候选合计最多发送 16 次 Join、bootstrap 总发送不超过 20 次，为 Confirm 留出额度；总预算可能只覆盖部分候选。

未收到合法 Cookie 时可继续下一候选，解决首选 AAAA 无响应但后续 A 可用的一类黑洞。收到首个合法 Cookie 后锁定该地址与原 socket，只有它能发送 Confirm；之后 ACK／快照丢失不会跨地址重新确认，防止不确定的接入占用多个成员名额。Cookie 本身不算连接成功，仍必须收到准确 ACK 和包含自身分配的完整快照。纯 AAAA 与数字 IPv6 的代码支持不等于真实外网可达性已验收。

连接期间不支持透明 NAT 重绑定或来源 IP／端口迁移。网络切换后需要结束失败适配器并显式重新入房；新连接使用新身份和 nonce。客户端每 3 秒发送 keepalive，9 秒收不到匹配 ACK 关闭会话；服务端在线项 15 秒空闲后过期。断开优先尝试一次 Leave，最多等待 200 毫秒本机 UDP 发送反馈，不等待网络确认。丢弃或重建 19443 逻辑 socket 不应关闭 19444，整个适配器断开才关闭两者。

连接取消不保留后台握手或心跳任务。Confirm 前取消不占在线名额；Confirm 后取消／超时可能已有一个服务端在线项，依赖空闲过期回收。在途 Confirm 仍可能在 Cookie 剩余有效期内首次到达，因此保守回收边界为剩余 Cookie 有效期（至多 5 秒）加 15 秒空闲和清理调度时间，不能保证立即释放。服务端排队 Data 在实际 UDP 发送前再次核对源会话仍在线且分配未变；离开、空闲过期或同 nonce 重入不能恢复旧副本，成员控制快照仍按原授权发送。

## 旧 v1 与后续验收

`sfu.rs` 的 LVSF v1 仍保留在独立的旧可选 listener；其注册没有 v2 的房票认证。`LANVOX_SFU_BIND` / `LANVOX_SFU_ENDPOINT` 不等于 v2 设置，默认 Compose 不开放该旧 UDP 服务。不要把 v1 暴露到不可信网络，也不要把其 endpoint 写入新 v2 房票。两协议不嗅探、不自动降级。

阶段 5 本机验证已通过：协议精确大小／MAC／篡改／乱序、服务端来源 cookie 与退役、IPv4／IPv6 回环 UDP、客户端取消及独立逻辑 socket、持续发送期间心跳，以及真实双 engine 的 presence、pinned QUIC、合成音视频与停机。执行结果统一写入 [实施台账](IMPLEMENTATION-PLAN.md)，未执行的检查不能累加为通过。

仍需独立环境验收：真实 Docker 镜像启动与 UDP 发布、外网双客户端、Windows↔Android、跨运营商 IPv6、DNS 黑洞、NAT／网络切换、丢包与限流、多人带宽和长时间资源占用。本地回环成功不证明这些目标已完成，也不证明 codec SFU 或自动拓扑切换已完成。

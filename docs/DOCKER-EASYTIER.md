# Docker 私有 EasyTier 引导与中继

更新日期：2026-12-08。本方案提供独立的 EasyTier 2.0.3 sidecar 配置，供 **EasyTier 模式房间**使用。已核实官方版本源码、镜像仓库 manifest、二进制层清单和 Compose YAML；本轮环境没有 Docker 命令，尚未运行容器、验证公网双端或 Windows↔Android。下文验收项不能视为已通过。

## 服务与协议

`deploy/docker-compose.easytier.yml` 启动真正的 `easytier-core` 进程；它不依赖 HTTP 控制面的运行状态，也不等待用户登录。LanVox 客户端嵌入同版本 EasyTier 2.0.3，用房票派生的 network name/secret 建立各自 overlay。sidecar 的独立 `lanvox-bootstrap` 身份不加入任何房间；EasyTier 的 foreign-network 机制为连接到同一引导节点的同房客户端提供发现与转发，并允许客户端继续尝试 P2P。

服务端无需知道或保存房票 PSK。不要把 LanVox 房票、HTTP Bearer token 或房间 overlay secret 填入 sidecar 命令。`--relay-network-whitelist` 默认只允许 `lanvox-*` 网络名；**它不是账户认证或访问控制秘密**，任何访问者都可以选择匹配名字。只为单房服务时可以收紧为该房间 `lanvox-` 加 room ID 前 12 个十六进制字符；仍应按实际用户范围设置防火墙、监测带宽与连接数。该旧版共享中继没有复用 LVSF v2 的房间预置、cookie、容量及限流机制，不能对公网滥用作同等保证。

sidecar 自身的 `lanvox-bootstrap` cluster 必须使用每次部署独立生成的强随机 secret。同名连接走的是自身 cluster 身份验证，**不经过 foreign whitelist**，因此不能使用空 secret。本配置强制通过本地 Compose secret 文件提供该凭据；正常 LanVox 房间作为不同 network 接入，不需要获知或分发这个 cluster secret。它不替代房票 PSK，也不限制匹配 whitelist 的外部房间使用中继。

2.0.3 没有名为 `--relay-only` 的参数。本配置使用源码可确认的 `--no-tun`，不设置 `--ipv4`、`--dhcp`、`--vpn-portal`、子网代理或出口节点；不挂载 `/dev/net/tun`、不请求 privileged/NET_ADMIN、不使用 host network，也不安装宿主路由。容器以非 root UID 运行，删除 capabilities，根文件系统只读，仅 `/tmp` 有有界临时写入空间。

上游 2.0.3 在 no-TUN 路径仍会尝试创建 ICMP raw socket；其 `IcmpProxy::start` 明确允许 no-TUN 模式下创建失败并继续。不应为此增加 NET_RAW；本方案不承诺宿主 ICMP／子网代理能力。TCP/UDP overlay 转发及内层 QUIC 应按后文另行验收。

这与 Docker 模式的 [LVSF v2 relay](DOCKER-RELAY.md) 是两条独立链路。EasyTier URI 填入 `bootstrap_peers`；Docker 模式仍使用 `sfu_addr` 中的 v2 endpoint。两种服务可在同一服务器并行部署，但不能互换 endpoint。IPv6 Assist API 仅收集成员已运行 listener 的提示，不会启动此 sidecar，也不会把 EasyTier 提示变成 Docker relay 的备用地址。

## 版本来源与可复核证据

- 官方 [v2.0.3 README 的 Self-Hosted Public Server](https://github.com/EasyTier/EasyTier/blob/v2.0.3/README.md#self-hosted-public-server)：共享节点允许其他 network 接入，并可省略虚拟 IPv4。
- tag `v2.0.3` 对应 commit `4dca25db8669408a8ecf37d9215a98e2d4fab6d0`。[CLI 源码](https://github.com/EasyTier/EasyTier/blob/4dca25db8669408a8ecf37d9215a98e2d4fab6d0/easytier/src/easytier-core.rs) 确认 `--no-tun`、`--listeners`、`--ipv6-listener`、`--rpc-portal`、`--relay-network-whitelist`；[foreign-network 源码](https://github.com/EasyTier/EasyTier/blob/4dca25db8669408a8ecf37d9215a98e2d4fab6d0/easytier/src/peers/foreign_network_manager.rs) 检查 whitelist 并维护转发。
- 官方 [Docker 发布 workflow](https://github.com/EasyTier/EasyTier/blob/4dca25db8669408a8ecf37d9215a98e2d4fab6d0/.github/workflows/docker.yml) 发布 `easytier/easytier`；[镜像 Dockerfile](https://github.com/EasyTier/EasyTier/blob/4dca25db8669408a8ecf37d9215a98e2d4fab6d0/.github/workflows/Dockerfile) 安装 core/cli，并以 `easytier-core` 为 entrypoint。
- Docker Hub `easytier/easytier:v2.0.3` 的 OCI index SHA-256 为 `6896cf43c9028bd9358cd198b1f9bf31b9492b9353b97fb5b777ce86eb2fc8c5`，包含 linux/amd64、linux/arm64。Compose 同时固定 tag 与 digest，避免 tag 漂移；这不等于独立的供应链签名认证或新版安全审计。
- amd64 manifest SHA-256 为 `7c802d570af14d4506a199fbb5700715f9a123da77984a8dae6b255425287540`；已检查其二进制层 SHA-256 `90470597438a65c084e3791a200f3a1b6ef26348449ff2f0eda2ba346d50cf0e`，包含 `/usr/local/bin/easytier-core` 与 `easytier-cli`。本轮未执行该 Linux 二进制，部署时仍须检查实际 `--version` 与 `--help`。

## 启动与接入

先在自己的部署机器上生成 secret 文件，勿把真实 secret 提交、打印或粘贴到命令参数。以下是需由部署者执行的生成示例，本轮没有创建真实 secret：

```sh
umask 077
mkdir -p deploy/data/easytier-secrets
chmod 700 deploy/data/easytier-secrets
python3 -c 'import pathlib,secrets; pathlib.Path("deploy/data/easytier-secrets/cluster-secret").write_text(secrets.token_hex(32), encoding="ascii")'
# Compose 文件来源 secrets 的 uid/gid/mode 在部分实现中不生效，Linux bind
# 保留原文件权限。仅文件设为可读，父目录保持0700，供容器非root UID读取。
chmod 444 deploy/data/easytier-secrets/cluster-secret
export LANVOX_EASYTIER_CLUSTER_SECRET_FILE="$(pwd)/deploy/data/easytier-secrets/cluster-secret"
```

`deploy/data/` 已在 `.gitignore` 中。生成示例使用 32 个随机字节的 64 位十六进制编码，没有换行。wrapper 只接受 32～512 **字节**、ASCII 33～126 的可见字符，拒绝空格、换行、NUL、非 ASCII、缺失或不可读文件；满足长度并不代表手写口令具有随机强度。环境变量只存文件路径，Compose 挂载到固定 `/run/secrets/easytier_cluster_secret`。若文件已存在，不要在运行中盲目覆盖；先停止 sidecar，再有意轮换并重建容器。Windows 部署应使用同样无 BOM／换行的 ASCII 文件及适当 ACL，并验证容器 UID 可读取，不能依赖示例的 POSIX chmod。

Linux 上父目录 `0700` 保护宿主路径，文件 `0444` 允许 bind 挂载后容器 UID 65532 读取；容器读取的是 `/run/secrets` 中的挂载文件，不需穿越原宿主私有父目录。Docker daemon／rootless daemon 的运行用户本身仍须能访问宿主源路径。不要把文件直接放在公开可遍历的宿主目录并设为 `0444`；若选择所有者映射加 `0400` 等更严格方案，须按具体 Docker 模式验证 UID 映射，不能假设 Compose 自动 chown。启动脚本也必须对容器 UID 可读；仓库常规 `0644` 权限已足够，无需执行位（entrypoint 用 `/bin/sh` 读取）。

在仓库根目录，先验证配置，再拉取固定镜像。检查实际 CLI 时显式覆盖 entrypoint，避免经过会抑制输出的生产 wrapper；这些命令不读取或传入 cluster secret：

```sh
docker compose -f deploy/docker-compose.easytier.yml config --quiet
docker compose -f deploy/docker-compose.easytier.yml pull
docker compose -f deploy/docker-compose.easytier.yml run --rm --no-deps --entrypoint /bin/sh lanvox-easytier -c 'test -r /run/secrets/easytier_cluster_secret && test -r /opt/lanvox/easytier-start.sh'
docker compose -f deploy/docker-compose.easytier.yml run --rm --no-deps --entrypoint easytier-core lanvox-easytier --version
docker compose -f deploy/docker-compose.easytier.yml run --rm --no-deps --entrypoint easytier-core lanvox-easytier --help
docker compose -f deploy/docker-compose.easytier.yml up -d
docker compose -f deploy/docker-compose.easytier.yml ps
docker compose -f deploy/docker-compose.easytier.yml exec lanvox-easytier easytier-cli --rpc-portal 127.0.0.1:15888 node
```

启动脚本以只读 bind 挂载自 `deploy/easytier-start.sh`，需和 Compose 一起部署；它必须保留 LF 换行，不能保存成 CRLF。Compose 禁止为缺失脚本自动创建宿主目录。

## Secret 与日志边界

上游 2.0.3 启动时无条件 `println!("{}", cfg.dump())`，会打印包括 `network_secret` 在内的完整配置。wrapper 验证文件后以 `exec` 启动 core，将其 **stdout 和 stderr 全部重定向到 `/dev/null`**。这也抑制正常事件、权限告警、bind 错误和 panic 文本；没有按字符串过滤或把错误转成成功。core 启动失败或退出的实际退出码仍由容器暴露，原生 RPC 健康检查继续独立运行。排障应检查容器状态、退出码、健康检查和 `node` 的 listener 列表，再逐项验证网络，不能期望 `docker logs` 提供 core 原因。

wrapper 自己只输出 `easytier_secret_unavailable` 或 `easytier_secret_invalid` 固定类别，不输出文件内容。不要启用 `sh -x`、`set -x`，不要改成回显参数；不要为排障直接绕过 wrapper 启动带真实 secret 的 core。secret 最终作为上游 CLI 参数存在于容器内进程参数中，Docker 管理员、宿主 root 或能进入该容器的用户仍有能力读取它；本方案防止常规启动日志泄漏，不抵抗这些管理权限。

已核实上游 CLI 的默认 `node`／`node info` 分支只输出虚拟 IP、hostname、proxy CIDR、peer ID、STUN 和 listener 等字段；`node config` 分支才打印完整 `node_info.config`。健康检查因此保留真实 `node` 请求。**不要执行或采集 `node config`**，也不要将 VPN portal 配置命令作为健康检查，后者亦可能包含私钥。

## HTTP 控制面与房票接入

与 HTTP 控制面一起部署时，用多个 `-f` 合并。把公开引导 URI 写入 `LANVOX_ASSIST_EASYTIER_RELAY`，例如在 shell 或未提交的本地环境配置中设置 `tcp://relay.example.net:11010`，再运行：

```sh
docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.easytier.yml config --quiet
docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.easytier.yml up -d
```

`relay.example.net` 是需替换的文档域名。不要给远端客户端发布 `lanvox-easytier:11010` 容器名、`127.0.0.1`、`0.0.0.0` 或 `[::]`。服务器配置只把 URI 写进**之后创建**的 EasyTier 房票；已存在票据不会自动回填。对离线房间，可在创建房间时显式填该 bootstrap URI；创建者和加入者都必须使用包含此引导入口的同一房票。单独启动 sidecar 不会让旧票据自动发现它。

HTTP 控制面支持多组 EasyTier 引导节点，Web Admin Dashboard 位于 `http://localhost:19443/admin`（自定义端口或域名时相应调整）。首个注册账户是服务器 Owner；仅 Owner 可以管理节点组、查看管理概览及修改账户角色。请在受信网络完成首次注册，并通过 HTTPS 反向代理公开管理界面。

- `LANVOX_ASSIST_EASYTIER_RELAY` 保留原有单节点配置；`LANVOX_ASSIST_EASYTIER_RELAYS` 接受逗号、分号或换行分隔的多个公开 URI。未在其他种子组中出现的 URL 合并到默认节点组。
- `LANVOX_EASYTIER_NODE_GROUPS` 接受 JSON 数组（字段 `name`、`region`、`description`、`role`、`enabled`、`priority`、`nodes`）或紧凑写法，例如 `主节点|华东|both=tcp://relay.example.net:11010,udp://relay.example.net:11010;备用|欧洲|relay=quic://backup.example.net:11010`。紧凑写法的优先级从 10 开始每组加 10；JSON 未指定时为 100，数值越小越优先。
- 允许 `tcp`、`udp`、`wg`、`quic`、`ws`、`wss`，必须显式提供 1～65535 端口；IPv6 地址用方括号。拒绝凭据、查询、片段及非空路径。每组 1～64 个 URL，最多 64 组；`role` 是 `mesh`、`relay` 或 `both` 的管理标签，不会启动服务或改变 sidecar 转发策略。
- 管理界面修改以原子方式持久化到 `state.json`，重启后优先使用持久化自定义组；自定义为空也不会重新启用环境种子。“重置”清除自定义状态并恢复当前环境种子。禁用的组不参与引导，其他组按优先级、名称、ID 排序并去重；会话最多发布 24 个活动节点，新 EasyTier 房票最多写入前 16 个。既有房票不改写，Docker/Tailscale 的票据行为不变。

TCP 方便 UDP 受限网络接入；要同时发布 TCP/UDP，请在节点组中显式配置两项。不要把容器本机 RPC 成功或管理概览中的节点数量解释为这些路径实际可达。

## 端口、IPv6 与健康检查

| 接口 | 配置与用途 | 是否公开 |
| --- | --- | --- |
| TCP 11010 | EasyTier TCP listener；IPv4 和 IPv6 listener 分开绑定 | 按 `LANVOX_EASYTIER_PORT` 发布 |
| UDP 11010 | EasyTier UDP listener；IPv6 通过显式 `--ipv6-listener` 固定端口 | 按相同宿主端口发布 |
| TCP 15888 | EasyTier 管理 RPC，绑定容器 `127.0.0.1` | 不发布 |
| TCP 19443 | LanVox HTTP 控制面，来自原基础 Compose | 独立服务 |
| UDP 5001 | 可选 LVSF v2，来自 `docker-compose.relay.yml` | 独立服务 |

2.0.3 单独传裸 `--listeners 11010` 会额外生成 WG 11011/UDP、WS 11011/TCP、WSS 11012/TCP。本配置显式列出 TCP/UDP listener，不开启或发布那些接口。`LANVOX_EASYTIER_PORT` 只改宿主端口；公开 URI 必须随之变更，容器内与健康检查端口不变。

上游 TCP/UDP socket 对 IPv6 在 bind 前显式设置 `only_v6=true`，因此同号 IPv4/IPv6 listener 不会因 IPv4-mapped 绑定冲突。2.0.3 逐 listener 传播 bind 失败（包括隐式 IPv6 listener），IPv6 被内核或容器完全禁用时可能使整个 core 启动失败。本配置当前要求 IPv6 socket 可创建，没有静默 IPv4-only 降级；没有可路由 IPv6 bridge 地址和完全无法创建 IPv6 socket是不同问题。

容器内绑定 IPv6 不证明公网 IPv6 可达。Docker Engine 的 IPv6 bridge、宿主发布代理、云端安全组和本机防火墙均须验收；不同 Linux Docker 与 Docker Desktop 的行为可能不同。数字 IPv6 URI 写成 `tcp://[公网IPv6]:11010` 或 `udp://[公网IPv6]:11010`。不要假设 DNS 的 AAAA、监听 `[::]` 或健康状态足以证明手机可入站，亦不要通过 host network 或 privileged 绕过未解决的部署问题。

本 sidecar 同时配置 IPv4 和 IPv6 listener；若同时叠加 `docker-compose.relay-ipv6.yml`，该文件改变的是 `lanvox-node` 的 relay UDP 发布与网络，不会把 EasyTier sidecar、HTTP 控制面或整个部署变成 IPv6-only。EasyTier 服务仍使用其默认 Compose 网络，公网 IPv6 发布是否可达应单独验证。

`docker compose up` 会由 Docker 创建 bridge／IPAM、发布端口，并按运行时配置设置宿主端口转发和隔离规则；这不等于自动配置了公网路由或云安全组。当前未指定 host IP 的 EasyTier 端口发布通常覆盖宿主所有可用接口。应验证实际 Docker 转发路径的访问限制；Linux 上只配置 UFW／INPUT 规则未必能限制 Docker 发布端口，需按 Docker 使用的 iptables／nftables 后端检查相应 forwarding 规则（例如适用时的 DOCKER-USER），Docker Desktop 则还涉及其 VM／转发层。不要将“容器无 NET_ADMIN”解释为启动 Compose 不改变宿主网络状态。

健康检查用 `easytier-cli ... node` 请求真实本机 RPC，失败会标记 unhealthy；它只证明进程/RPC 响应，不证明公网 UDP 通、房间成员可互达或音视频可播放。Compose 的 `restart: unless-stopped` 处理进程退出，不会因 unhealthy 自动重启。诊断时检查容器退出码、健康结果、listener 列表及下面的独立端到端验证；core 原始日志按上述凭据保护规则已被抑制。

## 部署验收门槛

| 检查 | 必须观察的结果 |
| --- | --- |
| 固定镜像与 CLI | 两架构所需平台可拉取；`--version` 确认 2.0.3；`--help` 包含所用选项 |
| Secret 校验与退出码 | 缺路径配置拒绝；文件缺失、过短、过长、NUL、换行、非ASCII拒绝且日志无内容；有效文件启动，core失败不被包装成成功 |
| 容器约束 | 无 privileged、TUN、host network、额外 capability；以非 root 和只读根启动；RPC 健康 |
| Listener | RPC健康且 `node` 显示四个 TCP/UDP v4/v6 11010 listener；15888 不对宿主公开；容器退出须保留失败状态 |
| 单独 TCP 与 UDP | 两客户端分别只使用 TCP、只使用 UDP 引导，均能加入同一 EasyTier 房间；不依赖另一个入口掩盖问题 |
| 实际转发 | 受控环境中阻断客户端直接互连，只允许访问 sidecar，确认 route 是 relay、成员同步和双向合成音视频通过；恢复直接路径后再观察 P2P，不以两者同 LAN 成功代替 relay 验证 |
| 房间隔离 | 不同房票客户端不互相成为同房成员；匹配名称但错误 room secret 不能获得目标房媒体；whitelist 不匹配拒绝 foreign 网络 |
| Cluster 隔离 | 使用 `lanvox-bootstrap` 同名但空／错误 secret 的节点不能加入中继自身 cluster；正常不同 network 的房间无需 cluster secret |
| 外部地址族 | IPv4-only、IPv6-only、双栈分别实测，并包含 Windows↔Android 与跨运营商；记录实际使用的公开 URI/端口 |
| 重启与失联 | sidecar 重启/停止后客户端不假报媒体成功；复联或显式重入符合现有客户端行为，且无残留 TUN/路由 |
| 并行服务 | HTTP、EasyTier 和 v2 relay 可同时监听各自端口；EasyTier 票用 bootstrap URI，Docker 票仍用 v2 endpoint |
| 资源与运营 | 并发、带宽、长期 RSS/CPU/线程和日志增长有界且在部署预算内；验证防火墙允许范围与运营监控 |

本轮未运行上述容器/端到端门槛。后续发现镜像、参数或权限不兼容时，应报告实际失败并修复；不能为获得绿色健康状态退回 `--version` 探针，也不能把未执行的实网验证标成完成。

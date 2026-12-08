# 自建服务器事件流与恢复同步

2026-12-08，阶段 10。客户端使用 fetch streaming 读取 `GET /api/v1/events`，通过 `Authorization: Bearer …` 鉴权。服务器拒绝该端点的任何 query，统一返回 401，包括同时携带有效 Bearer 的请求。其它 API 的鉴权规则不变。客户端保留反向代理 base path，并拒绝事件请求重定向。

新客户端可连接已经支持 Bearer 的旧服务端。新服务端不再支持旧客户端的 EventSource query token 调用，部署时应升级客户端。TLS、CORS 和平台明文 HTTP 限制继续生效；反向代理应关闭事件路由的响应缓冲，示例见 `deploy/docker-compose.yml`。跨域请求使用 Authorization 预检，不使用 cookies。

## 事件与恢复

事件仍为 `connected`、`rooms_updated`、`announcements_updated` 和 `ipv6_assist_updated`，服务端每 15 秒发送保活注释。revision 是失效提示，没有历史回放或 Last-Event-ID 语义；客户端不根据 JavaScript 数值精度比较它来决定权限或去重。

每次 connected 和全局房间失效都会查询房间列表、当前房间的媒体公告及 IPv6 helper。查询仅 GET，不发布或撤回本机 helper。后两类事件只更新匹配的当前房间。三类同步分别单飞，进行中收到新事件只保留一次后续刷新；账户、订阅和房间代校验阻止迟到响应覆盖当前状态。关闭订阅取消其查询。

网络错误、EOF、429 和服务端暂时错误按约 1、2、4、8、16、30 秒退避并加入抖动，一次只拥有一个事件请求。10 秒内没有合法首事件或其后 45 秒没有字节活动就取消重连。401/403 撤销当前会话并停止重连；旧订阅的鉴权失败不能撤销新账户。204 和其它永久客户端错误停止订阅。退出、切服和组件清理都会取消请求与计时器。

## 资源与兼容

解析器按字节分行，接受 UTF-8 任意分块、流首 BOM、CRLF、CR、LF 和多条 data；单行最多 16 KiB、未结束事件最多 64 KiB。只接受白名单事件及对应 JSON shape，EOF 半帧丢弃。大块数据分批解析并让出任务，不累计整个连接历史，不输出 token、响应体或原始网络错误。

WebView 缺少响应流 reader 或 TextDecoder 时，客户端先关闭流请求，再以 Bearer 短 GET 校验可用性，每 15 秒触发状态查询。侧栏显示“定时刷新”；正常流、连接、重连和不可用状态分别显示。降级仍受 TLS、CORS 和 Android release 明文网络政策限制，不能绕过这些限制。

短 JSON 请求的超时覆盖响应头和响应体；订阅查询支持外部取消，避免旧请求永久占用同步任务。事件流与短请求分别拥有取消与计时状态。

## 验收范围

阶段日志和归档见 [实施台账](IMPLEMENTATION-PLAN.md)。真实 HTTP fixture 验证 Bearer、CORS、拒绝 query、事件顺序、注销与过期；浏览器使用实际 Node HTTP 分块流验证读取、重连查询、退出关流、拒绝重定向、超限取消和无 reader 降级。解析器与状态同步另有确定性回归。

本阶段移除客户端生成的 SSE URL token。bearer 仍存在 JS 内存，完整原生网络代理尚未实现；服务端不能清除外部代理历史日志。浏览器测试不能代替 Windows WebView2 或 Android 发行包的网络、后台与生命周期验收。没有安装或操作用户手机。


同步 HTTP 的资源边界在阶段 18 接入：成功 JSON 2 MiB、错误 body 64 KiB，fetch 与读取共用原期限，严格 UTF-8/JSON、迟到响应取消并保持 store 提交屏障。此变更不重写 SSE 解析或 streamless polling：polling 仍不消费房间 body，其后有界同步刷新负责取得完整数据。最终门槛见 [实施台账](IMPLEMENTATION-PLAN.md)。

(() => {
  "use strict";

  const TOKEN_KEY = "lanvox_admin_token";
  const THEME_KEY = "lanvox_admin_theme";
  const ALLOWED_SCHEMES = new Set(["tcp", "udp", "wg", "quic", "ws", "wss"]);

  const state = {
    token: sessionStorage.getItem(TOKEN_KEY) || "",
    theme: localStorage.getItem(THEME_KEY) === "light" ? "light" : "dark",
    authMode: "login",
    health: null,
    account: null,
    overview: null,
    activeNav: "overview",
    roomModeFilter: "all",
    roomSearch: "",
    sseStatus: "disconnected",
    sseAbort: null,
    sseReconnectTimer: null,
    busy: false,
  };

  const els = {
    authGate: document.getElementById("auth-gate"),
    authSubtitle: document.getElementById("auth-subtitle"),
    authHealthStrip: document.getElementById("auth-health-strip"),
    authModeTabs: document.getElementById("auth-mode-tabs"),
    authForm: document.getElementById("auth-form"),
    authUsername: document.getElementById("auth-username"),
    authDisplayWrap: document.getElementById("auth-display-wrap"),
    authDisplayName: document.getElementById("auth-display-name"),
    authPassword: document.getElementById("auth-password"),
    authError: document.getElementById("auth-error"),
    authSubmit: document.getElementById("auth-submit"),
    authThemeBtn: document.getElementById("auth-theme-btn"),
    adminShell: document.getElementById("admin-shell"),
    sidebar: document.getElementById("sidebar"),
    sidebarBackdrop: document.getElementById("sidebar-backdrop"),
    sidebarVersion: document.getElementById("sidebar-version"),
    sidebarServerUrl: document.getElementById("sidebar-server-url"),
    navBadgeEt: document.getElementById("nav-badge-et"),
    navBadgeRooms: document.getElementById("nav-badge-rooms"),
    navBadgeAccounts: document.getElementById("nav-badge-accounts"),
    dockAvatar: document.getElementById("dock-avatar"),
    dockDisplayName: document.getElementById("dock-display-name"),
    dockUsername: document.getElementById("dock-username"),
    themeToggleBtn: document.getElementById("theme-toggle-btn"),
    logoutBtn: document.getElementById("logout-btn"),
    mobileMenuBtn: document.getElementById("mobile-menu-btn"),
    topbarTitle: document.getElementById("topbar-title"),
    sseBadge: document.getElementById("sse-badge"),
    refreshBtn: document.getElementById("refresh-btn"),
    topbarPrimaryBtn: document.getElementById("topbar-primary-btn"),
    content: document.getElementById("content"),
    modalRoot: document.getElementById("modal-root"),
    modalTitle: document.getElementById("modal-title"),
    modalBody: document.getElementById("modal-body"),
    modalClose: document.getElementById("modal-close"),
    toastRoot: document.getElementById("toast-root"),
  };

  function escapeHtml(value) {
    return String(value ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  }

  function themeIconSvg(theme) {
    if (theme === "light") {
      return '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z"/></svg>';
    }
    return '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="4"/><path d="M12 2v2"/><path d="M12 20v2"/><path d="m4.93 4.93 1.41 1.41"/><path d="m17.66 17.66 1.41 1.41"/><path d="M2 12h2"/><path d="M20 12h2"/><path d="m6.34 17.66-1.41 1.41"/><path d="m19.07 4.93-1.41 1.41"/></svg>';
  }

  function applyTheme(theme) {
    state.theme = theme === "light" ? "light" : "dark";
    localStorage.setItem(THEME_KEY, state.theme);
    if (state.theme === "light") {
      document.documentElement.setAttribute("data-theme", "light");
    } else {
      document.documentElement.removeAttribute("data-theme");
    }
    const icon = themeIconSvg(state.theme);
    els.themeToggleBtn.innerHTML = icon;
    els.authThemeBtn.innerHTML = icon;
  }

  function toast(message, isError = false) {
    const item = document.createElement("div");
    item.className = `toast${isError ? " is-error" : ""}`;
    item.innerHTML = `<span class="dot ${isError ? "red" : "green"}"></span><span>${escapeHtml(message)}</span>`;
    els.toastRoot.appendChild(item);
    window.setTimeout(() => item.remove(), 3400);
  }

  async function copyText(text, label = "内容") {
    if (!text) return;
    try {
      await navigator.clipboard.writeText(text);
      toast(`已复制${label}`);
    } catch {
      const area = document.createElement("textarea");
      area.value = text;
      area.style.position = "fixed";
      area.style.opacity = "0";
      document.body.appendChild(area);
      area.select();
      try {
        document.execCommand("copy");
        toast(`已复制${label}`);
      } catch {
        toast("剪贴板不可用，请手动复制", true);
      }
      area.remove();
    }
  }

  function formatDuration(seconds) {
    const total = Math.max(0, Number(seconds) || 0);
    const days = Math.floor(total / 86400);
    const hours = Math.floor((total % 86400) / 3600);
    const mins = Math.floor((total % 3600) / 60);
    const secs = Math.floor(total % 60);
    if (days > 0) return `${days}天 ${hours}小时`;
    if (hours > 0) return `${hours}小时 ${mins}分`;
    if (mins > 0) return `${mins}分 ${secs}秒`;
    return `${secs}秒`;
  }

  function formatTime(ms) {
    if (!ms) return "—";
    try {
      return new Date(ms).toLocaleString("zh-CN", { hour12: false });
    } catch {
      return "—";
    }
  }

  function roleLabel(role) {
    if (role === "mesh") return { text: "自动组网", tone: "accent" };
    if (role === "relay") return { text: "中继转发", tone: "amber" };
    return { text: "组网 + 中继", tone: "green" };
  }

  function modeLabel(mode) {
    if (mode === "docker") return { text: "Docker 中继", tone: "amber" };
    if (mode === "tailscale") return { text: "Tailscale", tone: "neutral" };
    return { text: "EasyTier", tone: "accent" };
  }

  function validateEasyTierUrl(raw) {
    const trimmed = String(raw || "").trim();
    if (!trimmed) return { ok: false, error: "地址不能为空" };
    if (trimmed.length > 256) return { ok: false, error: "超过 256 字符限制" };
    if (/[\s\x00-\x1f\x7f@#?]/.test(trimmed)) {
      return { ok: false, error: "包含非法空白或控制/保留字符" };
    }
    const idx = trimmed.indexOf("://");
    if (idx <= 0) return { ok: false, error: "缺少协议前缀（如 tcp:// 或 udp://）" };
    const scheme = trimmed.slice(0, idx).toLowerCase();
    if (!ALLOWED_SCHEMES.has(scheme)) {
      return { ok: false, error: `协议不支持（仅支持 tcp/udp/wg/quic/ws/wss）` };
    }
    let rest = trimmed.slice(idx + 3);
    if (rest.endsWith("/")) rest = rest.slice(0, -1);
    if (rest.includes("/")) return { ok: false, error: "不应包含路径段" };

    let host = "";
    let portStr = "";
    if (rest.startsWith("[")) {
      const end = rest.indexOf("]:");
      if (end <= 1) return { ok: false, error: "IPv6 地址需使用 [addr]:port 格式" };
      host = rest.slice(1, end);
      portStr = rest.slice(end + 2);
    } else {
      const colon = rest.lastIndexOf(":");
      if (colon <= 0) return { ok: false, error: "缺少显式端口（例如 :11010）" };
      host = rest.slice(0, colon);
      portStr = rest.slice(colon + 1);
      if (host.includes(":")) return { ok: false, error: "IPv6 地址请用方括号包裹" };
    }
    if (!host) return { ok: false, error: "主机名为空" };
    if (!/^\d+$/.test(portStr)) return { ok: false, error: "端口必须是数字" };
    const port = Number(portStr);
    if (!Number.isInteger(port) || port < 1 || port > 65535) {
      return { ok: false, error: "端口需在 1-65535 之间" };
    }
    const canonical = rest.startsWith("[")
      ? `${scheme}://[${host}]:${port}`
      : `${scheme}://${host}:${port}`;
    return { ok: true, value: canonical, scheme };
  }

  function parseNodeLines(text) {
    const tokens = String(text || "")
      .split(/[\r\n,;]+/)
      .map((item) => item.trim())
      .filter(Boolean);
    const valid = [];
    const seen = new Set();
    const invalid = [];
    for (const raw of tokens) {
      const check = validateEasyTierUrl(raw);
      if (!check.ok) {
        invalid.push({ raw, error: check.error });
      } else if (!seen.has(check.value)) {
        seen.add(check.value);
        valid.push(check.value);
      }
    }
    return { valid, invalid };
  }

  function parseCompactOrJsonGroups(raw) {
    const trimmed = String(raw || "").trim();
    if (!trimmed) return { ok: true, groups: [] };
    if (trimmed.startsWith("[")) {
      let parsed;
      try {
        parsed = JSON.parse(trimmed);
      } catch (err) {
        return { ok: false, error: `JSON 格式错误：${err.message}` };
      }
      if (!Array.isArray(parsed)) return { ok: false, error: "JSON 根节点必须是数组" };
      return { ok: true, groups: parsed };
    }
    const segments = trimmed.split(/[;\r\n]+/).map((s) => s.trim()).filter(Boolean);
    const groups = [];
    for (let i = 0; i < segments.length; i++) {
      const seg = segments[i];
      const eq = seg.indexOf("=");
      if (eq <= 0) {
        return { ok: false, error: `第 ${i + 1} 组缺少 "=" 分隔符（格式：组名|区域|角色=url1,url2）` };
      }
      const meta = seg.slice(0, eq).split("|").map((s) => s.trim());
      const name = meta[0];
      const region = meta[1] || "";
      const rawRole = (meta[2] || "both").toLowerCase();
      const role = ["mesh", "relay", "both"].includes(rawRole) ? rawRole : "both";
      const parsedNodes = parseNodeLines(seg.slice(eq + 1));
      if (parsedNodes.invalid.length > 0) {
        return {
          ok: false,
          error: `分组「${name}」包含无效节点 ${parsedNodes.invalid[0].raw}：${parsedNodes.invalid[0].error}`,
        };
      }
      if (parsedNodes.valid.length === 0) {
        return { ok: false, error: `分组「${name}」至少需要 1 个有效节点地址` };
      }
      groups.push({
        name,
        region,
        description: "",
        role,
        enabled: true,
        priority: (i + 1) * 10,
        nodes: parsedNodes.valid,
      });
    }
    return { ok: true, groups };
  }

  function groupsToCompactEnv(groups) {
    return (groups || [])
      .filter((g) => g.enabled)
      .map((g) => {
        const header = [g.name, g.region || "", g.role || "both"]
          .filter((part, idx) => idx === 0 || part)
          .join("|");
        return `${header}=${(g.nodes || []).join(",")}`;
      })
      .join(";");
  }

  function groupsToJsonEnv(groups) {
    const clean = (groups || []).map((g) => ({
      name: g.name,
      region: g.region || "",
      description: g.description || "",
      role: g.role || "both",
      enabled: Boolean(g.enabled),
      priority: Number(g.priority) || 100,
      nodes: g.nodes || [],
    }));
    return JSON.stringify(clean);
  }

  async function apiFetch(path, opts = {}) {
    const headers = new Headers(opts.headers || {});
    if (opts.body !== undefined && !headers.has("Content-Type")) {
      headers.set("Content-Type", "application/json");
    }
    if (opts.auth !== false && state.token) {
      headers.set("Authorization", `Bearer ${state.token}`);
    }
    const res = await fetch(path, {
      method: opts.method || "GET",
      headers,
      body: opts.body !== undefined ? JSON.stringify(opts.body) : undefined,
      credentials: "omit",
      cache: "no-store",
    });
    if (res.status === 204) return null;
    const text = await res.text();
    let data = null;
    if (text) {
      try {
        data = JSON.parse(text);
      } catch {
        data = { message: text };
      }
    }
    if (!res.ok) {
      const msg = (data && (data.message || data.error)) || `请求失败（HTTP ${res.status}）`;
      const error = new Error(msg);
      error.status = res.status;
      error.code = data?.error || "http_error";
      throw error;
    }
    return data;
  }

  function setToken(token) {
    state.token = token || "";
    if (state.token) {
      sessionStorage.setItem(TOKEN_KEY, state.token);
    } else {
      sessionStorage.removeItem(TOKEN_KEY);
    }
  }

  function stopSse() {
    if (state.sseReconnectTimer) {
      clearTimeout(state.sseReconnectTimer);
      state.sseReconnectTimer = null;
    }
    if (state.sseAbort) {
      state.sseAbort.abort();
      state.sseAbort = null;
    }
    setSseBadge("disconnected");
  }

  function setSseBadge(status) {
    state.sseStatus = status;
    if (status === "open") {
      els.sseBadge.className = "tag tag-green";
      els.sseBadge.innerHTML = '<span class="dot green"></span> 实时同步';
    } else if (status === "retrying") {
      els.sseBadge.className = "tag tag-amber";
      els.sseBadge.innerHTML = '<span class="dot amber"></span> 重连中';
    } else {
      els.sseBadge.className = "tag tag-neutral";
      els.sseBadge.textContent = "连接中…";
    }
  }

  function startSse() {
    stopSse();
    if (!state.token) return;
    const controller = new AbortController();
    state.sseAbort = controller;
    setSseBadge("connecting");

    (async () => {
      try {
        const res = await fetch("/api/v1/events", {
          method: "GET",
          headers: {
            Authorization: `Bearer ${state.token}`,
            Accept: "text/event-stream",
          },
          credentials: "omit",
          cache: "no-store",
          signal: controller.signal,
        });
        if (res.status === 401 || res.status === 403) {
          handleUnauthorized();
          return;
        }
        if (!res.ok || !res.body) throw new Error("sse_unavailable");
        const reader = res.body.getReader();
        const decoder = new TextDecoder();
        let buffer = "";
        let refreshQueued = false;
        while (!controller.signal.aborted) {
          const { done, value } = await reader.read();
          if (done) break;
          buffer += decoder.decode(value, { stream: true });
          const frames = buffer.split(/\r?\n\r?\n/);
          buffer = frames.pop() || "";
          for (const frame of frames) {
            if (!frame.trim() || frame.startsWith(":")) continue;
            if (frame.includes("event: connected")) {
              setSseBadge("open");
            } else if (frame.includes("event: rooms_updated")) {
              if (!refreshQueued) {
                refreshQueued = true;
                window.setTimeout(() => {
                  refreshQueued = false;
                  void loadOverview(true);
                }, 180);
              }
            }
          }
        }
      } catch {
        // Reconnect below unless aborted
      }
      if (!controller.signal.aborted && state.token) {
        setSseBadge("retrying");
        state.sseReconnectTimer = window.setTimeout(() => startSse(), 3500);
      }
    })();
  }

  function handleUnauthorized(msg = "登录会话已失效，请重新登录") {
    stopSse();
    setToken("");
    state.account = null;
    state.overview = null;
    closeModal();
    showAuthGate(msg);
  }

  async function refreshHealth() {
    try {
      state.health = await apiFetch("/healthz", { auth: false });
    } catch {
      state.health = null;
    }
    renderAuthGateInfo();
  }

  function renderAuthGateInfo() {
    const h = state.health;
    if (!h) {
      els.authSubtitle.textContent = "无法连接到服务器 /healthz 接口";
      els.authHealthStrip.innerHTML = '<span class="dot red"></span> <span>服务离线</span>';
      return;
    }
    const noAccounts = Number(h.accountCount) === 0;
    els.authModeTabs.classList.toggle("is-hidden", !noAccounts && false);
    if (noAccounts) {
      setAuthMode("register");
      els.authSubtitle.textContent = "检测到全新部署，请创建首个管理员（Owner）账户";
    } else {
      els.authSubtitle.textContent = "使用服务器管理员（Owner）账户登录控制面板";
    }
    els.authHealthStrip.innerHTML = [
      `<span><span class="dot green"></span> 在线 v${escapeHtml(h.version || "0.1.2")}</span>`,
      `<span>账户 ${Number(h.accountCount || 0)}</span>`,
      `<span>房间 ${Number(h.roomCount || 0)}</span>`,
      `<span>EasyTier 节点组 ${Number(h.activeEasyTierGroupCount || 0)}/${Number(h.easyTierGroupCount || 0)}</span>`,
    ].join("");
  }

  function setAuthMode(mode) {
    state.authMode = mode === "register" ? "register" : "login";
    els.authModeTabs.querySelectorAll("button").forEach((btn) => {
      btn.classList.toggle("is-active", btn.dataset.authMode === state.authMode);
    });
    els.authDisplayWrap.classList.toggle("is-hidden", state.authMode !== "register");
    els.authSubmit.textContent =
      state.authMode === "register" ? "创建管理员并进入后台" : "登录管理后台";
    els.authError.classList.add("is-hidden");
  }

  function showAuthGate(errorMessage = "") {
    els.adminShell.classList.add("is-hidden");
    els.authGate.classList.remove("is-hidden");
    if (errorMessage) {
      els.authError.textContent = errorMessage;
      els.authError.classList.remove("is-hidden");
    } else {
      els.authError.classList.add("is-hidden");
    }
    void refreshHealth();
  }

  function showAdminShell() {
    els.authGate.classList.add("is-hidden");
    els.adminShell.classList.remove("is-hidden");
  }

  async function loadOverview(silent = false) {
    if (!state.token) return;
    try {
      const [me, overview] = await Promise.all([
        state.account ? Promise.resolve(null) : apiFetch("/api/v1/auth/me"),
        apiFetch("/api/v1/admin/overview"),
      ]);
      if (me && me.account) state.account = me.account;
      state.overview = overview;
      updateChrome();
      renderActiveView();
      if (!silent) showAdminShell();
    } catch (err) {
      if (err.status === 401) {
        handleUnauthorized();
      } else if (err.status === 403) {
        handleUnauthorized("当前账户不是管理员（Owner），无法进入管理后台。");
      } else {
        toast(err.message || "加载服务器数据失败", true);
      }
    }
  }

  function updateChrome() {
    const ov = state.overview;
    if (!ov) return;
    const h = ov.health || {};
    els.sidebarVersion.textContent = `v${h.version || "0.1.2"}`;
    els.sidebarServerUrl.textContent = ov.serverUrl || window.location.origin;
    els.navBadgeEt.textContent = String((ov.easyTierNodeGroups || []).length);
    els.navBadgeRooms.textContent = String((ov.rooms || []).length);
    els.navBadgeAccounts.textContent = String((ov.accounts || []).length);

    if (state.account) {
      const dn = state.account.displayName || state.account.username;
      els.dockAvatar.textContent = dn.slice(0, 1).toUpperCase();
      els.dockDisplayName.textContent = dn;
      els.dockUsername.textContent = `@${state.account.username} · Owner`;
    }

    const titles = {
      overview: ["运行概览", "新增 EasyTier 节点组"],
      easytier: ["EasyTier 多组节点管理", "新增节点组"],
      rooms: ["常驻房间管理", "创建常驻房间"],
      accounts: ["账户与权限", "刷新账户"],
      deploy: ["部署与环境配置", "复制环境变量"],
    };
    const [title, cta] = titles[state.activeNav] || titles.overview;
    els.topbarTitle.textContent = title;
    els.topbarPrimaryBtn.textContent = cta;

    document.querySelectorAll(".nav-item").forEach((item) => {
      item.classList.toggle("is-active", item.dataset.nav === state.activeNav);
    });
  }

  function renderActiveView() {
    if (!state.overview) return;
    if (state.activeNav === "overview") renderOverview();
    else if (state.activeNav === "easytier") renderEasyTierView();
    else if (state.activeNav === "rooms") renderRoomsView();
    else if (state.activeNav === "accounts") renderAccountsView();
    else if (state.activeNav === "deploy") renderDeployView();
  }

  function renderOverview() {
    const ov = state.overview;
    const h = ov.health || {};
    const groups = ov.easyTierNodeGroups || [];
    const activeGroups = groups.filter((g) => g.enabled);
    const activeNodes = ov.activeEasyTierNodes || [];
    const rooms = ov.rooms || [];

    const dispatchHtml =
      activeNodes.length > 0
        ? `<div class="dispatch-chips">${activeNodes
            .map(
              (url, idx) => `
              <span class="dispatch-chip mono">
                <span class="dispatch-index">#${idx + 1}</span>
                <span>${escapeHtml(url)}</span>
                <button type="button" class="icon-btn" data-copy="${escapeHtml(url)}" data-copy-label="节点地址" title="复制" style="width:22px;height:22px">
                  <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>
                </button>
              </span>`,
            )
            .join("")}</div>`
        : `<div class="empty-state" style="padding:20px 12px">
             <strong>尚未启用任何 EasyTier 辅助节点</strong>
             <span class="muted-sm">前往「EasyTier 节点组」添加多组公网或私有节点，新创建的 EasyTier 房间与已连接客户端将自动下发组网与中继地址。</span>
             <button type="button" class="btn btn-primary btn-sm" data-action="open-group-modal">立即配置节点组</button>
           </div>`;

    els.content.innerHTML = `
      <div class="page-stack">
        <div class="kpi-grid">
          <div class="panel kpi-card">
            <div class="kpi-label"><span>服务状态</span><span class="tag tag-green">运行中</span></div>
            <div class="kpi-value mono">v${escapeHtml(h.version || "0.1.2")}</div>
            <div class="kpi-sub">已运行 ${escapeHtml(formatDuration(ov.uptimeSeconds))} · Rev #${Number(ov.revision || 0)}</div>
          </div>
          <div class="panel kpi-card">
            <div class="kpi-label"><span>EasyTier 辅助节点</span><span class="tag tag-accent">${activeGroups.length}/${groups.length} 组启用</span></div>
            <div class="kpi-value mono">${activeNodes.length}</div>
            <div class="kpi-sub">自动下发至 EasyTier 房间与客户端</div>
          </div>
          <div class="panel kpi-card">
            <div class="kpi-label"><span>常驻房间</span><span class="tag tag-neutral">${Number(ov.onlineMemberCount || 0)} 人在线</span></div>
            <div class="kpi-value mono">${rooms.length}</div>
            <div class="kpi-sub">累计记忆成员 ${Number(ov.totalMemberCount || 0)} 人次</div>
          </div>
          <div class="panel kpi-card">
            <div class="kpi-label"><span>注册账户</span><span class="tag tag-neutral">Token ${Math.round((ov.tokenTtlSeconds || 3600) / 60)}m</span></div>
            <div class="kpi-value mono">${(ov.accounts || []).length}</div>
            <div class="kpi-sub">${(ov.accounts || []).filter((a) => a.role === "owner").length} 名管理员 · ${(ov.accounts || []).filter((a) => a.role !== "owner").length} 名成员</div>
          </div>
        </div>

        <section class="panel panel-pad">
          <div class="panel-head">
            <div>
              <h3>实时下发 EasyTier 引导 / 中继队列</h3>
              <p class="muted-sm">按分组优先级去重合并，创建 EasyTier 房间及客户端入房时自动注入 bootstrap_peers</p>
            </div>
            <div class="toolbar-actions">
              ${
                activeNodes.length > 0
                  ? `<button type="button" class="btn btn-subtle btn-sm" data-copy="${escapeHtml(activeNodes.join(","))}" data-copy-label="节点列表">复制全部节点</button>`
                  : ""
              }
              <button type="button" class="btn btn-subtle btn-sm" data-go-nav="easytier">管理节点组</button>
            </div>
          </div>
          ${dispatchHtml}
        </section>

        <section class="panel panel-pad">
          <div class="panel-head">
            <h3>服务接入端点与能力</h3>
            <button type="button" class="btn btn-subtle btn-sm" data-go-nav="deploy">查看 Docker 配置</button>
          </div>
          <div class="info-grid">
            <div class="info-box">
              <div><small>HTTP 控制面地址（客户端填写）</small><strong class="mono">${escapeHtml(ov.serverUrl)}</strong></div>
              <button type="button" class="btn btn-subtle btn-xs" data-copy="${escapeHtml(ov.serverUrl)}" data-copy-label="服务器地址">复制</button>
            </div>
            <div class="info-box">
              <div><small>LVSF v2 加密 UDP 中继</small><strong class="mono">${escapeHtml(ov.relayV2Endpoint || "未启用（仅控制面）")}</strong></div>
              <span class="tag ${ov.relayV2Endpoint ? "tag-green" : "tag-neutral"}">${ov.relayV2Endpoint ? "已启用" : "未配置"}</span>
            </div>
            <div class="info-box">
              <div><small>Tailscale 私有控制面</small><strong class="mono">${escapeHtml(ov.assistTailscaleControlUrl || "未配置")}</strong></div>
              <span class="tag ${ov.assistTailscaleControlUrl ? "tag-green" : "tag-neutral"}">${ov.assistTailscaleControlUrl ? "已配置" : "可选"}</span>
            </div>
            <div class="info-box">
              <div><small>EasyTier 配置来源</small><strong>${ov.easytierGroupsCustomized ? "管理后台实时持久化（state.json）" : "Docker 环境变量默认引导"}</strong></div>
              <span class="tag ${ov.easytierGroupsCustomized ? "tag-accent" : "tag-neutral"}">${ov.easytierGroupsCustomized ? "自定义" : "ENV"}</span>
            </div>
          </div>
        </section>
      </div>
    `;
  }

  function renderEasyTierView() {
    const ov = state.overview;
    const groups = ov.easyTierNodeGroups || [];
    const activeNodes = ov.activeEasyTierNodes || [];
    const envSeeds = ov.envSeedGroups || [];

    const cardsHtml =
      groups.length > 0
        ? `<div class="group-grid">${groups
            .map((g) => {
              const r = roleLabel(g.role);
              return `
                <article class="panel group-card ${g.enabled ? "" : "is-disabled"}">
                  <div class="group-card-head">
                    <div class="group-title-wrap">
                      <div class="group-title-line">
                        <span class="dot ${g.enabled ? "green" : ""}"></span>
                        <strong>${escapeHtml(g.name)}</strong>
                        <span class="tag tag-${r.tone}">${r.text}</span>
                        ${g.region ? `<span class="tag tag-neutral">${escapeHtml(g.region)}</span>` : ""}
                        <span class="tag tag-neutral mono" title="数值越小优先级越高">P${Number(g.priority)}</span>
                      </div>
                      ${g.description ? `<p class="muted-sm">${escapeHtml(g.description)}</p>` : ""}
                    </div>
                    <button
                      type="button"
                      class="switch ${g.enabled ? "is-on" : ""}"
                      role="switch"
                      aria-checked="${g.enabled ? "true" : "false"}"
                      title="${g.enabled ? "点击停用该组" : "点击启用该组"}"
                      data-action="toggle-group"
                      data-group-id="${escapeHtml(g.id)}"
                      data-enabled="${g.enabled ? "1" : "0"}"
                    ><span class="switch-thumb"></span></button>
                  </div>

                  <div class="node-list">
                    ${(g.nodes || [])
                      .map((url) => {
                        const scheme = (url.split("://")[0] || "tcp").toUpperCase();
                        return `
                          <div class="node-pill mono">
                            <span class="node-proto">${escapeHtml(scheme)}</span>
                            <span class="node-addr" title="${escapeHtml(url)}">${escapeHtml(url)}</span>
                            <button type="button" class="icon-btn" style="width:24px;height:24px" data-copy="${escapeHtml(url)}" data-copy-label="节点地址" title="复制地址">
                              <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>
                            </button>
                          </div>
                        `;
                      })
                      .join("")}
                  </div>

                  <div class="group-card-foot">
                    <span class="muted-xs">${(g.nodes || []).length} 个节点 · 更新于 ${escapeHtml(formatTime(g.updatedAt))}</span>
                    <div class="toolbar-actions">
                      <button type="button" class="btn btn-subtle btn-xs" data-action="edit-group" data-group-id="${escapeHtml(g.id)}">编辑</button>
                      <button type="button" class="btn btn-subtle btn-xs" data-action="duplicate-group" data-group-id="${escapeHtml(g.id)}">复制组</button>
                      <button type="button" class="btn btn-danger-ghost btn-xs" data-action="delete-group" data-group-id="${escapeHtml(g.id)}">删除</button>
                    </div>
                  </div>
                </article>
              `;
            })
            .join("")}</div>`
        : `<div class="panel empty-state">
             <strong>尚未配置任何 EasyTier 节点组</strong>
             <p class="muted-sm">你可以按区域、运营商或用途（如「华东主节点」「香港中继」「IPv6 辅助」）创建多组节点。<br/>所有启用中的节点会按优先级自动合并并下发给 EasyTier 房间与客户端。</p>
             <div class="toolbar-actions">
               <button type="button" class="btn btn-primary btn-sm" data-action="open-group-modal">新增第一组节点</button>
               <button type="button" class="btn btn-subtle btn-sm" data-action="open-bulk-modal">批量导入 / 环境变量</button>
             </div>
           </div>`;

    els.content.innerHTML = `
      <div class="page-stack">
        <div class="callout-bar">
          <div class="callout-copy">
            <strong>多组 EasyTier 自动组网 / 中继辅助下发</strong>
            <small>支持 <code>tcp://</code> <code>udp://</code> <code>wg://</code> <code>quic://</code> <code>ws://</code> <code>wss://</code>（含 IPv6 <code>[addr]:port</code>）。启用多组时自动按优先级合并去重并即时同步到所有在线客户端。</small>
          </div>
          <div class="toolbar-actions">
            <button type="button" class="btn btn-primary btn-sm" data-action="open-group-modal">新增节点组</button>
            <button type="button" class="btn btn-subtle btn-sm" data-action="open-bulk-modal">批量导入 / 导出 ENV</button>
            ${
              ov.easytierGroupsCustomized
                ? `<button type="button" class="btn btn-subtle btn-sm" data-action="reset-groups" title="恢复为 Docker 环境变量中的 ${envSeeds.length} 组初始配置">恢复 ENV 默认 (${envSeeds.length})</button>`
                : ""
            }
          </div>
        </div>

        <section class="panel panel-pad">
          <div class="panel-head">
            <h3>当前实际下发节点（${activeNodes.length} 个有效地址）</h3>
            <span class="tag ${activeNodes.length > 0 ? "tag-green" : "tag-neutral"}">${activeNodes.length > 0 ? "下发已激活" : "未下发"}</span>
          </div>
          ${
            activeNodes.length > 0
              ? `<div class="dispatch-chips">${activeNodes
                  .map(
                    (url, i) => `<span class="dispatch-chip mono"><span class="dispatch-index">#${i + 1}</span>${escapeHtml(url)}</span>`,
                  )
                  .join("")}</div>`
              : `<p class="muted-sm">当前没有处于启用状态的 EasyTier 节点组。</p>`
          }
        </section>

        ${cardsHtml}
      </div>
    `;
  }

  function renderRoomsView() {
    const ov = state.overview;
    const allRooms = ov.rooms || [];
    const query = state.roomSearch.trim().toLowerCase();
    const filtered = allRooms.filter((r) => {
      if (state.roomModeFilter !== "all" && r.mode !== state.roomModeFilter) return false;
      if (query) {
        const hay = `${r.roomName} ${r.hostName} ${r.roomId} ${(r.members || []).map((m) => m.username + " " + m.displayName).join(" ")}`.toLowerCase();
        if (!hay.includes(query)) return false;
      }
      return true;
    });

    const listHtml =
      filtered.length > 0
        ? `<div class="room-list">${filtered
            .map((r) => {
              const ml = modeLabel(r.mode);
              const online = (r.members || []).filter((m) => m.online).length;
              return `
                <article class="panel docker-room-card">
                  <div class="docker-room-head">
                    <div class="docker-room-title">
                      <span class="dot ${online > 0 ? "green" : ""}"></span>
                      <strong>${escapeHtml(r.roomName)}</strong>
                      <span class="tag tag-${ml.tone}">${ml.text}</span>
                      ${r.assistedRelay ? '<span class="tag tag-green">已注入节点辅助</span>' : ""}
                      <span class="muted-xs mono">${online} 在线 / ${Number(r.maxMembers)} 上限 · ${(r.members || []).length} 记忆成员</span>
                    </div>
                    <div class="docker-room-actions">
                      <button type="button" class="btn btn-subtle btn-xs" data-copy="${escapeHtml(r.ticketUri)}" data-copy-label="房间邀请码">复制邀请码</button>
                      <button type="button" class="btn btn-danger-ghost btn-xs" data-action="delete-room" data-room-id="${escapeHtml(r.roomId)}" data-room-name="${escapeHtml(r.roomName)}">删除房间</button>
                    </div>
                  </div>

                  <div class="member-chip-list">
                    ${(r.members || [])
                      .map(
                        (m) => `
                        <span class="member-chip ${m.online ? "is-online" : ""}">
                          <span class="dot ${m.online ? "green" : ""}"></span>
                          <strong>${escapeHtml(m.displayName)}</strong>
                          <span class="mono muted-xs">@${escapeHtml(m.username)}</span>
                          ${m.role === "owner" ? '<span class="tag tag-accent" style="padding:0 6px;font-size:10.5px">房主</span>' : ""}
                          ${
                            m.role !== "owner"
                              ? `<button type="button" class="member-chip-remove" title="移出成员" data-action="remove-room-member" data-room-id="${escapeHtml(r.roomId)}" data-username="${escapeHtml(m.username)}">✕</button>`
                              : ""
                          }
                        </span>
                      `,
                      )
                      .join("")}
                  </div>

                  <form class="invite-inline-form" data-action="invite-room-member" data-room-id="${escapeHtml(r.roomId)}">
                    <input type="text" name="username" placeholder="输入服务器用户名邀请进房（如 @alex）" maxlength="32" required />
                    <button type="submit" class="btn btn-subtle btn-sm">邀请成员</button>
                  </form>
                </article>
              `;
            })
            .join("")}</div>`
        : `<div class="panel empty-state">
             <strong>${allRooms.length === 0 ? "暂无常驻房间" : "没有符合筛选条件的房间"}</strong>
             <span class="muted-sm">通过管理后台或 LanVox 客户端创建的常驻房间会持久化在服务器中。</span>
             ${allRooms.length === 0 ? '<button type="button" class="btn btn-primary btn-sm" data-action="open-room-modal">创建第一个常驻房间</button>' : ""}
           </div>`;

    els.content.innerHTML = `
      <div class="page-stack">
        <div class="filter-bar">
          <div class="seg-control">
            <button type="button" class="${state.roomModeFilter === "all" ? "is-active" : ""}" data-room-filter="all">全部 (${allRooms.length})</button>
            <button type="button" class="${state.roomModeFilter === "easytier" ? "is-active" : ""}" data-room-filter="easytier">EasyTier</button>
            <button type="button" class="${state.roomModeFilter === "docker" ? "is-active" : ""}" data-room-filter="docker">Docker 中继</button>
            <button type="button" class="${state.roomModeFilter === "tailscale" ? "is-active" : ""}" data-room-filter="tailscale">Tailscale</button>
          </div>
          <div class="toolbar-actions">
            <input id="room-search-input" class="search-input" type="search" value="${escapeHtml(state.roomSearch)}" placeholder="搜索房间名 / 成员…" />
            <button type="button" class="btn btn-primary btn-sm" data-action="open-room-modal">创建常驻房间</button>
          </div>
        </div>
        ${listHtml}
      </div>
    `;

    const searchInput = document.getElementById("room-search-input");
    if (searchInput) {
      searchInput.addEventListener("input", (e) => {
        state.roomSearch = e.target.value;
        renderRoomsView();
        const fresh = document.getElementById("room-search-input");
        if (fresh) {
          fresh.focus();
          fresh.setSelectionRange(fresh.value.length, fresh.value.length);
        }
      });
    }
  }

  function renderAccountsView() {
    const ov = state.overview;
    const accounts = ov.accounts || [];
    const myId = state.account?.userId;
    const ownerCount = accounts.filter((a) => a.role === "owner").length;

    els.content.innerHTML = `
      <div class="page-stack">
        <div class="callout-bar">
          <div class="callout-copy">
            <strong>服务器注册账户（${accounts.length}）</strong>
            <small>Owner 角色可登录本管理后台并管理多组 EasyTier 节点、所有房间与其他成员角色。系统至少保留 1 名 Owner。</small>
          </div>
        </div>

        <div class="panel table-wrap">
          <table class="data-table">
            <thead>
              <tr>
                <th>用户</th>
                <th>角色</th>
                <th>创建房间</th>
                <th>加入房间</th>
                <th style="text-align:right">操作</th>
              </tr>
            </thead>
            <tbody>
              ${accounts
                .map((acc) => {
                  const isSelf = acc.userId === myId;
                  const isOwner = acc.role === "owner";
                  const canDemote = isOwner && ownerCount > 1;
                  const canDelete = !isSelf && (!isOwner || ownerCount > 1);
                  return `
                    <tr>
                      <td>
                        <div class="user-cell">
                          <span class="avatar ${isSelf ? "avatar-self" : ""}">${escapeHtml((acc.displayName || acc.username).slice(0, 1).toUpperCase())}</span>
                          <div>
                            <strong>${escapeHtml(acc.displayName)} ${isSelf ? '<span class="tag tag-accent">当前</span>' : ""}</strong>
                            <div class="mono muted-xs">@${escapeHtml(acc.username)}</div>
                          </div>
                        </div>
                      </td>
                      <td><span class="tag ${isOwner ? "tag-accent" : "tag-neutral"}">${isOwner ? "Owner 管理员" : "Member 成员"}</span></td>
                      <td class="mono">${Number(acc.ownedRoomCount || 0)}</td>
                      <td class="mono">${Number(acc.memberRoomCount || 0)}</td>
                      <td style="text-align:right">
                        <div class="toolbar-actions" style="justify-content:flex-end">
                          ${
                            isOwner
                              ? `<button type="button" class="btn btn-subtle btn-xs" ${canDemote ? "" : "disabled"} data-action="set-account-role" data-user-id="${escapeHtml(acc.userId)}" data-role="member">降级为成员</button>`
                              : `<button type="button" class="btn btn-subtle btn-xs" data-action="set-account-role" data-user-id="${escapeHtml(acc.userId)}" data-role="owner">设为管理员</button>`
                          }
                          <button type="button" class="btn btn-danger-ghost btn-xs" ${canDelete ? "" : "disabled"} data-action="delete-account" data-user-id="${escapeHtml(acc.userId)}" data-username="${escapeHtml(acc.username)}">删除</button>
                        </div>
                      </td>
                    </tr>
                  `;
                })
                .join("")}
            </tbody>
          </table>
        </div>
      </div>
    `;
  }

  function renderDeployView() {
    const ov = state.overview;
    const groups = ov.easyTierNodeGroups || [];
    const compact = groupsToCompactEnv(groups);
    const jsonEnv = groupsToJsonEnv(groups);
    const composeSnippet = [
      "services:",
      "  lanvox-node:",
      "    image: ghcr.io/yghfv/lanvox/server:latest",
      "    ports:",
      '      - "19443:19443/tcp"',
      "    environment:",
      `      LANVOX_SERVER_URL: "${ov.serverUrl}"`,
      compact
        ? `      LANVOX_EASYTIER_NODE_GROUPS: '${compact.replace(/'/g, "''")}'`
        : '      LANVOX_EASYTIER_NODE_GROUPS: "华东主节点|CN-East|both=tcp://your-node-1:11010,udp://your-node-1:11010;香港中继|HK|relay=tcp://your-node-2:11010"',
      '      LANVOX_ENABLE_EASYTIER_RELAY: "true"',
      "    volumes:",
      "      - ./data:/var/lib/lanvox",
    ].join("\n");

    els.content.innerHTML = `
      <div class="page-stack">
        <section class="panel panel-pad">
          <div class="panel-head">
            <div>
              <h3>Docker Compose 多组 EasyTier 环境变量配置</h3>
              <p class="muted-sm">可直接粘贴至 <code>deploy/docker-compose.yml</code> 或 <code>.env</code>，新容器启动时将自动载入这些节点组</p>
            </div>
            <button type="button" class="btn btn-primary btn-sm" data-copy="${escapeHtml(composeSnippet)}" data-copy-label="docker-compose.yml 片段">复制 Compose 片段</button>
          </div>
          <pre class="code-box">${escapeHtml(composeSnippet)}</pre>
        </section>

        <section class="panel panel-pad">
          <div class="panel-head">
            <h3>LANVOX_EASYTIER_NODE_GROUPS（紧凑格式）</h3>
            <button type="button" class="btn btn-subtle btn-sm" data-copy="${escapeHtml(compact)}" data-copy-label="紧凑 ENV 配置">复制</button>
          </div>
          <pre class="code-box">${escapeHtml(compact || "# 暂无已启用的 EasyTier 节点组")}</pre>
        </section>

        <section class="panel panel-pad">
          <div class="panel-head">
            <h3>LANVOX_EASYTIER_NODE_GROUPS（完整 JSON 格式）</h3>
            <button type="button" class="btn btn-subtle btn-sm" data-copy="${escapeHtml(jsonEnv)}" data-copy-label="JSON ENV 配置">复制</button>
          </div>
          <pre class="code-box">${escapeHtml(jsonEnv)}</pre>
        </section>
      </div>
    `;
  }

  function openModal(title, html) {
    els.modalTitle.textContent = title;
    els.modalBody.innerHTML = html;
    els.modalRoot.classList.remove("is-hidden");
  }

  function closeModal() {
    els.modalRoot.classList.add("is-hidden");
    els.modalBody.innerHTML = "";
  }

  function openGroupModal(existing = null, duplicate = false) {
    const isEdit = Boolean(existing && !duplicate);
    const title = isEdit
      ? `编辑节点组 · ${existing.name}`
      : duplicate
        ? `复制节点组 · ${existing.name}`
        : "新增 EasyTier 节点组";

    const nameVal = existing ? (duplicate ? `${existing.name} (副本)` : existing.name) : "";
    const regionVal = existing ? existing.region || "" : "";
    const descVal = existing ? existing.description || "" : "";
    const roleVal = existing ? existing.role || "both" : "both";
    const priorityVal = existing ? Number(existing.priority ?? 100) : ((state.overview?.easyTierNodeGroups?.length || 0) + 1) * 10;
    const enabledVal = existing ? Boolean(existing.enabled) : true;
    const nodesVal = existing ? (existing.nodes || []).join("\n") : "";

    openModal(
      title,
      `
      <form id="group-form" class="form-stack">
        <div class="field-row-2">
          <label class="field">
            <span>节点组名称 *</span>
            <input name="name" value="${escapeHtml(nameVal)}" placeholder="如：华东主节点 / 香港中继" maxlength="64" required />
          </label>
          <label class="field">
            <span>区域 / 标签</span>
            <input name="region" value="${escapeHtml(regionVal)}" placeholder="如：CN-East / HK / IPv6" maxlength="48" />
          </label>
        </div>

        <div class="field-row-2">
          <label class="field">
            <span>用途角色</span>
            <select name="role">
              <option value="both" ${roleVal === "both" ? "selected" : ""}>自动组网 + 中继转发（推荐）</option>
              <option value="mesh" ${roleVal === "mesh" ? "selected" : ""}>仅自动组网引导（Mesh）</option>
              <option value="relay" ${roleVal === "relay" ? "selected" : ""}>仅中继回落（Relay）</option>
            </select>
          </label>
          <label class="field">
            <span>下发优先级（0-9999，越小越优先）</span>
            <input name="priority" type="number" min="0" max="9999" value="${priorityVal}" required />
          </label>
        </div>

        <label class="field">
          <span>备注说明</span>
          <input name="description" value="${escapeHtml(descVal)}" placeholder="可选，如：阿里云 100Mbps 公网节点，支持 TCP/UDP 双栈" maxlength="200" />
        </label>

        <div class="field">
          <span>EasyTier 节点地址（每行一个，或用逗号分隔）*</span>
          <div class="quick-proto-bar">
            <span class="muted-xs">快速插入：</span>
            <button type="button" class="btn btn-subtle btn-xs" data-insert-proto="tcp://host:11010">+ tcp://</button>
            <button type="button" class="btn btn-subtle btn-xs" data-insert-proto="udp://host:11010">+ udp://</button>
            <button type="button" class="btn btn-subtle btn-xs" data-insert-proto="quic://host:11012">+ quic://</button>
            <button type="button" class="btn btn-subtle btn-xs" data-insert-proto="wg://host:11011">+ wg://</button>
            <button type="button" class="btn btn-subtle btn-xs" data-insert-proto="tcp://[2001:db8::1]:11010">+ IPv6</button>
          </div>
          <textarea id="group-nodes-input" name="nodes" class="mono" placeholder="tcp://et1.example.com:11010&#10;udp://et1.example.com:11010&#10;tcp://[2001:db8::10]:11010" required>${escapeHtml(nodesVal)}</textarea>
        </div>

        <div id="group-nodes-validation" class="validation-preview"></div>

        <div class="switch-row">
          <div class="switch-row-text">
            <strong>启用此节点组</strong>
            <small>关闭后保留配置但不会下发给客户端和新房间</small>
          </div>
          <button type="button" id="group-enabled-switch" class="switch ${enabledVal ? "is-on" : ""}" role="switch" aria-checked="${enabledVal ? "true" : "false"}">
            <span class="switch-thumb"></span>
          </button>
        </div>

        <div id="group-form-error" class="alert-box is-hidden"></div>

        <div class="modal-foot">
          <button type="button" class="btn btn-subtle" data-close-modal>取消</button>
          <button type="submit" class="btn btn-primary">${isEdit ? "保存修改" : "创建节点组"}</button>
        </div>
      </form>
      `,
    );

    const form = document.getElementById("group-form");
    const textarea = document.getElementById("group-nodes-input");
    const preview = document.getElementById("group-nodes-validation");
    const enabledSwitch = document.getElementById("group-enabled-switch");
    const errBox = document.getElementById("group-form-error");
    let enabled = enabledVal;

    function updateValidation() {
      const parsed = parseNodeLines(textarea.value);
      if (parsed.valid.length === 0 && parsed.invalid.length === 0) {
        preview.innerHTML = '<span class="muted-xs">请输入至少 1 个有效 EasyTier 节点地址</span>';
        return parsed;
      }
      const parts = [
        `<div class="validation-line"><span>格式校验结果</span><span class="tag ${parsed.invalid.length ? "tag-red" : "tag-green"}">${parsed.valid.length} 有效 · ${parsed.invalid.length} 无效</span></div>`,
      ];
      for (const bad of parsed.invalid.slice(0, 4)) {
        parts.push(`<div class="muted-xs" style="color:var(--alert-text)">✕ <span class="mono">${escapeHtml(bad.raw)}</span> — ${escapeHtml(bad.error)}</div>`);
      }
      preview.innerHTML = parts.join("");
      return parsed;
    }

    textarea.addEventListener("input", updateValidation);
    updateValidation();

    enabledSwitch.addEventListener("click", () => {
      enabled = !enabled;
      enabledSwitch.classList.toggle("is-on", enabled);
      enabledSwitch.setAttribute("aria-checked", enabled ? "true" : "false");
    });

    form.querySelectorAll("[data-insert-proto]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const snippet = btn.dataset.insertProto;
        const prefix = textarea.value.trim() ? `${textarea.value.trimEnd()}\n` : "";
        textarea.value = `${prefix}${snippet}`;
        textarea.focus();
        updateValidation();
      });
    });

    form.addEventListener("submit", async (e) => {
      e.preventDefault();
      errBox.classList.add("is-hidden");
      const parsed = updateValidation();
      if (parsed.invalid.length > 0) {
        errBox.textContent = `请先修正 ${parsed.invalid.length} 条格式无效的节点地址`;
        errBox.classList.remove("is-hidden");
        return;
      }
      if (parsed.valid.length === 0) {
        errBox.textContent = "请至少填写 1 个有效的 EasyTier 节点地址";
        errBox.classList.remove("is-hidden");
        return;
      }
      const fd = new FormData(form);
      const body = {
        name: String(fd.get("name") || "").trim(),
        region: String(fd.get("region") || "").trim(),
        description: String(fd.get("description") || "").trim(),
        role: String(fd.get("role") || "both"),
        priority: Number(fd.get("priority") || 100),
        enabled,
        nodes: parsed.valid,
      };
      try {
        if (isEdit) {
          await apiFetch(`/api/v1/admin/easytier-groups/${encodeURIComponent(existing.id)}`, {
            method: "PATCH",
            body,
          });
          toast(`已更新节点组「${body.name}」`);
        } else {
          await apiFetch("/api/v1/admin/easytier-groups", {
            method: "POST",
            body,
          });
          toast(`已添加节点组「${body.name}」`);
        }
        closeModal();
        await loadOverview(true);
      } catch (err) {
        errBox.textContent = err.message || "保存失败";
        errBox.classList.remove("is-hidden");
      }
    });
  }

  function openBulkImportModal() {
    const groups = state.overview?.easyTierNodeGroups || [];
    const currentCompact = groupsToCompactEnv(groups);
    const currentJson = groupsToJsonEnv(groups);

    openModal(
      "批量导入 / 导出多组 EasyTier 节点",
      `
      <form id="bulk-form" class="form-stack">
        <p class="muted-sm">支持粘贴 <strong>JSON 数组</strong> 或 <strong>紧凑环境变量格式</strong>（<code>组名|区域|角色=url1,url2;组2=url3</code>），保存后将整体替换当前节点组列表并立即下发。</p>
        <div class="toolbar-actions">
          <button type="button" class="btn btn-subtle btn-xs" id="fill-compact-btn">载入当前（紧凑格式）</button>
          <button type="button" class="btn btn-subtle btn-xs" id="fill-json-btn">载入当前（JSON）</button>
          <button type="button" class="btn btn-subtle btn-xs" id="fill-example-btn">填入多组示例</button>
        </div>
        <label class="field">
          <span>节点组配置内容</span>
          <textarea id="bulk-input" class="mono" style="min-height:160px" placeholder="华东主节点|CN-East|both=tcp://1.2.3.4:11010,udp://1.2.3.4:11010&#10;香港中继|HK|relay=tcp://5.6.7.8:11010">${escapeHtml(currentCompact)}</textarea>
        </label>
        <div id="bulk-error" class="alert-box is-hidden"></div>
        <div class="modal-foot">
          <button type="button" class="btn btn-subtle" data-close-modal>取消</button>
          <button type="submit" class="btn btn-primary">应用并替换节点组</button>
        </div>
      </form>
      `,
    );

    const textarea = document.getElementById("bulk-input");
    const errBox = document.getElementById("bulk-error");
    document.getElementById("fill-compact-btn").addEventListener("click", () => {
      textarea.value = currentCompact;
    });
    document.getElementById("fill-json-btn").addEventListener("click", () => {
      textarea.value = JSON.stringify(JSON.parse(currentJson), null, 2);
    });
    document.getElementById("fill-example-btn").addEventListener("click", () => {
      textarea.value = [
        "华东主节点|CN-East|both=tcp://et-east.example.com:11010,udp://et-east.example.com:11010",
        "香港中继节点|HK|relay=tcp://et-hk.example.com:11010,quic://et-hk.example.com:11012",
        "备用 IPv6 引导|Global-v6|mesh=tcp://[2001:db8::10]:11010",
      ].join("\n");
    });

    document.getElementById("bulk-form").addEventListener("submit", async (e) => {
      e.preventDefault();
      errBox.classList.add("is-hidden");
      const parsed = parseCompactOrJsonGroups(textarea.value);
      if (!parsed.ok) {
        errBox.textContent = parsed.error;
        errBox.classList.remove("is-hidden");
        return;
      }
      try {
        await apiFetch("/api/v1/admin/easytier-groups", {
          method: "PUT",
          body: { groups: parsed.groups },
        });
        toast(`已批量应用 ${parsed.groups.length} 组 EasyTier 节点`);
        closeModal();
        await loadOverview(true);
      } catch (err) {
        errBox.textContent = err.message || "批量应用失败";
        errBox.classList.remove("is-hidden");
      }
    });
  }

  function openCreateRoomModal() {
    const activeNodes = state.overview?.activeEasyTierNodes || [];
    const relayConfigured = Boolean(state.overview?.relayV2Endpoint);
    openModal(
      "创建常驻房间",
      `
      <form id="create-room-form" class="form-stack">
        <label class="field">
          <span>房间名称 *</span>
          <input name="roomName" placeholder="例如：深夜开黑大厅" maxlength="100" required />
        </label>
        <div class="field-row-2">
          <label class="field">
            <span>组网模式</span>
            <select name="mode">
              <option value="easytier">EasyTier（自动注入 ${activeNodes.length} 个辅助节点）</option>
              <option value="docker" ${relayConfigured ? "" : "disabled"}>Docker LVSF v2 中继${relayConfigured ? "" : "（未配置）"}</option>
              <option value="tailscale">Tailscale</option>
            </select>
          </label>
          <label class="field">
            <span>在线人数上限（1-50）</span>
            <input name="maxMembers" type="number" min="1" max="50" value="12" required />
          </label>
        </div>
        <div id="create-room-error" class="alert-box is-hidden"></div>
        <div class="modal-foot">
          <button type="button" class="btn btn-subtle" data-close-modal>取消</button>
          <button type="submit" class="btn btn-primary">创建房间</button>
        </div>
      </form>
      `,
    );

    const errBox = document.getElementById("create-room-error");
    document.getElementById("create-room-form").addEventListener("submit", async (e) => {
      e.preventDefault();
      errBox.classList.add("is-hidden");
      const fd = new FormData(e.target);
      try {
        const room = await apiFetch("/api/v1/rooms", {
          method: "POST",
          body: {
            roomName: String(fd.get("roomName") || "").trim(),
            mode: String(fd.get("mode") || "easytier"),
            maxMembers: Number(fd.get("maxMembers") || 12),
          },
        });
        toast(`已创建常驻房间「${room.roomName}」`);
        closeModal();
        await loadOverview(true);
      } catch (err) {
        errBox.textContent = err.message || "创建房间失败";
        errBox.classList.remove("is-hidden");
      }
    });
  }

  function closeMobileSidebar() {
    els.sidebar.classList.remove("is-open");
    els.sidebarBackdrop.classList.add("is-hidden");
  }

  // Event wiring
  els.authThemeBtn.addEventListener("click", () => applyTheme(state.theme === "dark" ? "light" : "dark"));
  els.themeToggleBtn.addEventListener("click", () => applyTheme(state.theme === "dark" ? "light" : "dark"));

  els.authModeTabs.addEventListener("click", (e) => {
    const btn = e.target.closest("button[data-auth-mode]");
    if (btn) setAuthMode(btn.dataset.authMode);
  });

  els.authForm.addEventListener("submit", async (e) => {
    e.preventDefault();
    els.authError.classList.add("is-hidden");
    const username = els.authUsername.value.trim();
    const password = els.authPassword.value;
    const displayName = els.authDisplayName.value.trim();
    if (!username || password.length < 4) {
      els.authError.textContent = "请输入用户名与至少 4 位密码";
      els.authError.classList.remove("is-hidden");
      return;
    }
    els.authSubmit.disabled = true;
    try {
      const endpoint = state.authMode === "register" ? "/api/v1/auth/register" : "/api/v1/auth/login";
      const payload =
        state.authMode === "register"
          ? { username, password, displayName: displayName || undefined }
          : { username, password };
      const session = await apiFetch(endpoint, { method: "POST", body: payload, auth: false });
      if (!session || !session.token) throw new Error("服务器未返回有效令牌");
      if (session.account?.role !== "owner") {
        // Immediately revoke non-owner admin login attempt
        await apiFetch("/api/v1/auth/logout", {
          method: "POST",
          headers: { Authorization: `Bearer ${session.token}` },
          auth: false,
        }).catch(() => {});
        throw new Error("当前账户角色为普通成员（Member），仅管理员（Owner）可登录后台");
      }
      setToken(session.token);
      state.account = session.account;
      els.authPassword.value = "";
      await loadOverview(false);
      startSse();
      toast(`欢迎回来，@${session.account.username}`);
    } catch (err) {
      els.authError.textContent = err.message || "认证失败";
      els.authError.classList.remove("is-hidden");
    } finally {
      els.authSubmit.disabled = false;
    }
  });

  els.logoutBtn.addEventListener("click", async () => {
    const token = state.token;
    stopSse();
    setToken("");
    state.account = null;
    state.overview = null;
    if (token) {
      await apiFetch("/api/v1/auth/logout", {
        method: "POST",
        headers: { Authorization: `Bearer ${token}` },
        auth: false,
      }).catch(() => {});
    }
    showAuthGate();
    toast("已安全退出管理后台");
  });

  els.refreshBtn.addEventListener("click", () => {
    void loadOverview(true).then(() => toast("已同步最新状态"));
  });

  els.topbarPrimaryBtn.addEventListener("click", () => {
    if (state.activeNav === "rooms") openCreateRoomModal();
    else if (state.activeNav === "accounts") void loadOverview(true);
    else if (state.activeNav === "deploy") {
      const compact = groupsToCompactEnv(state.overview?.easyTierNodeGroups || []);
      void copyText(compact, "LANVOX_EASYTIER_NODE_GROUPS");
    } else {
      openGroupModal();
    }
  });

  document.querySelectorAll(".nav-item").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.activeNav = btn.dataset.nav || "overview";
      closeMobileSidebar();
      updateChrome();
      renderActiveView();
    });
  });

  els.mobileMenuBtn.addEventListener("click", () => {
    els.sidebar.classList.add("is-open");
    els.sidebarBackdrop.classList.remove("is-hidden");
  });
  els.sidebarBackdrop.addEventListener("click", closeMobileSidebar);

  els.modalClose.addEventListener("click", closeModal);
  els.modalRoot.addEventListener("click", (e) => {
    if (e.target === els.modalRoot || e.target.closest("[data-close-modal]")) {
      closeModal();
    }
  });
  window.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && !els.modalRoot.classList.contains("is-hidden")) {
      closeModal();
    }
  });

  // Delegated click & form handlers inside main content
  els.content.addEventListener("click", async (e) => {
    const copyEl = e.target.closest("[data-copy]");
    if (copyEl) {
      await copyText(copyEl.dataset.copy, copyEl.dataset.copyLabel || "内容");
      return;
    }

    const navEl = e.target.closest("[data-go-nav]");
    if (navEl) {
      state.activeNav = navEl.dataset.goNav;
      updateChrome();
      renderActiveView();
      return;
    }

    const filterEl = e.target.closest("[data-room-filter]");
    if (filterEl) {
      state.roomModeFilter = filterEl.dataset.roomFilter;
      renderRoomsView();
      return;
    }

    const actionEl = e.target.closest("[data-action]");
    if (!actionEl) return;
    const action = actionEl.dataset.action;

    if (action === "open-group-modal") {
      openGroupModal();
      return;
    }
    if (action === "open-bulk-modal") {
      openBulkImportModal();
      return;
    }
    if (action === "open-room-modal") {
      openCreateRoomModal();
      return;
    }

    if (action === "edit-group" || action === "duplicate-group") {
      const group = (state.overview?.easyTierNodeGroups || []).find((g) => g.id === actionEl.dataset.groupId);
      if (group) openGroupModal(group, action === "duplicate-group");
      return;
    }

    if (action === "toggle-group") {
      const groupId = actionEl.dataset.groupId;
      const nextEnabled = actionEl.dataset.enabled !== "1";
      try {
        await apiFetch(`/api/v1/admin/easytier-groups/${encodeURIComponent(groupId)}`, {
          method: "PATCH",
          body: { enabled: nextEnabled },
        });
        toast(nextEnabled ? "已启用节点组并下发" : "已停用节点组");
        await loadOverview(true);
      } catch (err) {
        toast(err.message || "更新节点组失败", true);
      }
      return;
    }

    if (action === "delete-group") {
      const groupId = actionEl.dataset.groupId;
      const group = (state.overview?.easyTierNodeGroups || []).find((g) => g.id === groupId);
      if (!window.confirm(`确定删除节点组「${group?.name || groupId}」吗？`)) return;
      try {
        await apiFetch(`/api/v1/admin/easytier-groups/${encodeURIComponent(groupId)}`, { method: "DELETE" });
        toast("节点组已删除");
        await loadOverview(true);
      } catch (err) {
        toast(err.message || "删除节点组失败", true);
      }
      return;
    }

    if (action === "reset-groups") {
      if (!window.confirm("确定恢复为 Docker 环境变量中的初始 EasyTier 节点组配置吗？")) return;
      try {
        await apiFetch("/api/v1/admin/easytier-groups/reset", { method: "POST" });
        toast("已恢复为环境变量默认配置");
        await loadOverview(true);
      } catch (err) {
        toast(err.message || "恢复配置失败", true);
      }
      return;
    }

    if (action === "delete-room") {
      const { roomId, roomName } = actionEl.dataset;
      if (!window.confirm(`确定删除常驻房间「${roomName}」吗？此操作不可撤销。`)) return;
      try {
        await apiFetch(`/api/v1/rooms/${encodeURIComponent(roomId)}`, { method: "DELETE" });
        toast(`已删除房间「${roomName}」`);
        await loadOverview(true);
      } catch (err) {
        toast(err.message || "删除房间失败", true);
      }
      return;
    }

    if (action === "remove-room-member") {
      const { roomId, username } = actionEl.dataset;
      try {
        await apiFetch(`/api/v1/rooms/${encodeURIComponent(roomId)}/members/${encodeURIComponent(username)}`, {
          method: "DELETE",
        });
        toast(`已移出 @${username}`);
        await loadOverview(true);
      } catch (err) {
        toast(err.message || "移出成员失败", true);
      }
      return;
    }

    if (action === "set-account-role") {
      const { userId, role } = actionEl.dataset;
      try {
        await apiFetch(`/api/v1/admin/accounts/${encodeURIComponent(userId)}/role`, {
          method: "PATCH",
          body: { role },
        });
        toast(`已更新账户角色为 ${role === "owner" ? "Owner" : "Member"}`);
        await loadOverview(true);
      } catch (err) {
        toast(err.message || "更新角色失败", true);
      }
      return;
    }

    if (action === "delete-account") {
      const { userId, username } = actionEl.dataset;
      if (!window.confirm(`确定删除账户 @${username} 吗？该账户的所有会话将被立即吊销。`)) return;
      try {
        await apiFetch(`/api/v1/admin/accounts/${encodeURIComponent(userId)}`, { method: "DELETE" });
        toast(`已删除账户 @${username}`);
        await loadOverview(true);
      } catch (err) {
        toast(err.message || "删除账户失败", true);
      }
    }
  });

  els.content.addEventListener("submit", async (e) => {
    const form = e.target.closest('form[data-action="invite-room-member"]');
    if (!form) return;
    e.preventDefault();
    const roomId = form.dataset.roomId;
    const input = form.querySelector('input[name="username"]');
    const username = String(input?.value || "").trim().replace(/^@+/, "");
    if (!username) return;
    try {
      await apiFetch(`/api/v1/rooms/${encodeURIComponent(roomId)}/invite`, {
        method: "POST",
        body: { username },
      });
      if (input) input.value = "";
      toast(`已邀请 @${username} 加入房间`);
      await loadOverview(true);
    } catch (err) {
      toast(err.message || "邀请失败", true);
    }
  });

  // Bootstrap
  applyTheme(state.theme);
  (async () => {
    if (state.token) {
      await loadOverview(false);
      if (state.token && state.overview) {
        startSse();
      }
    } else {
      showAuthGate();
    }
  })();
})();

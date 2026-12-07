import { useState } from "react";

type NetworkMode = "easytier" | "tailscale" | "docker";

export function App() {
  const [mode, setMode] = useState<NetworkMode>("easytier");
  const [ticketUri, setTicketUri] = useState("");
  const [roomName, setRoomName] = useState("周五开黑房");

  return (
    <main className="min-h-screen bg-zinc-950 text-zinc-100 p-6 flex flex-col gap-6">
      <header className="flex items-center justify-between border-b border-zinc-800 pb-4">
        <div>
          <h1 className="text-xl font-semibold tracking-tight">LanVox</h1>
          <p className="text-xs text-zinc-400">
            去中心化 / 混合组网游戏语音与超低延迟屏幕共享
          </p>
        </div>
        <span className="rounded-full bg-emerald-500/15 px-3 py-1 text-xs text-emerald-400 border border-emerald-500/30">
          无 TUN 用户态 · 免管理员权限
        </span>
      </header>

      <section className="grid grid-cols-1 md:grid-cols-2 gap-4">
        <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4 space-y-3">
          <h2 className="text-sm font-medium text-zinc-200">组网引擎模式</h2>
          <div className="flex gap-2">
            {(["easytier", "tailscale", "docker"] as const).map((item) => (
              <button
                key={item}
                onClick={() => setMode(item)}
                className={`px-3 py-1.5 rounded-lg text-xs font-medium border transition ${
                  mode === item
                    ? "bg-indigo-600 border-indigo-500 text-white"
                    : "bg-zinc-900 border-zinc-700 text-zinc-300 hover:border-zinc-500"
                }`}
              >
                {item === "easytier"
                  ? "模式 A: EasyTier"
                  : item === "tailscale"
                    ? "模式 B: Tailscale"
                    : "模式 C: Docker SFU"}
              </button>
            ))}
          </div>
          <div className="space-y-2 pt-2">
            <label className="block text-xs text-zinc-400">创建房间名称</label>
            <input
              value={roomName}
              onChange={(e) => setRoomName(e.target.value)}
              className="w-full rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-sm"
            />
          </div>
        </div>

        <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4 space-y-3">
          <h2 className="text-sm font-medium text-zinc-200">通过邀请码加入</h2>
          <input
            value={ticketUri}
            onChange={(e) => setTicketUri(e.target.value)}
            placeholder="粘贴 lanvox://v1/..."
            className="w-full rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-sm font-mono"
          />
          <p className="text-xs text-zinc-500">
            Phase 2 将通过 Tauri Commands 绑定 <code>create_room</code> / <code>join_room</code> 与原生 D3D11 渲染子窗口。
          </p>
        </div>
      </section>
    </main>
  );
}

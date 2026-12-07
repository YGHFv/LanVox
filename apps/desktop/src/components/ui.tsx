import { useEffect, useRef, useState, type ButtonHTMLAttributes, type ReactNode } from "react";
import { Check, Copy, LoaderCircle } from "lucide-react";
import { useLanVoxStore } from "../store/useLanVoxStore";

export function Logo() {
  return (
    <span className="logo-mark" aria-hidden="true">
      <svg viewBox="0 0 32 32" fill="none">
        <path d="M7 13v6m6-12v18m6-14v10m6-6v2" stroke="currentColor" strokeWidth="3.2" strokeLinecap="round" />
      </svg>
    </span>
  );
}

export function Tag({
  children,
  tone = "neutral",
  className = "",
}: {
  children: ReactNode;
  tone?: "neutral" | "green" | "amber" | "accent" | "red";
  className?: string;
}) {
  return <span className={`tag tag-${tone} ${className}`}>{children}</span>;
}

export function IconButton({
  label,
  children,
  className = "",
  ...props
}: ButtonHTMLAttributes<HTMLButtonElement> & { label: string }) {
  return (
    <button type="button" className={`icon-btn ${className}`} aria-label={label} title={label} {...props}>
      {children}
    </button>
  );
}

export function Spinner() {
  return <LoaderCircle size={14} className="spin-icon" aria-hidden="true" />;
}

export function CopyInvite({ compact = false }: { compact?: boolean }) {
  const ticket = useLanVoxStore((state) => state.snapshot.ticket_uri);
  const notify = useLanVoxStore((state) => state.notify);
  const [copied, setCopied] = useState(false);
  const timeout = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  useEffect(() => () => clearTimeout(timeout.current), []);
  useEffect(() => {
    setCopied(false);
  }, [ticket]);

  async function copy() {
    if (!ticket) return;
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(ticket);
      } else {
        const input = document.createElement("textarea");
        input.value = ticket;
        input.style.cssText = "position:fixed;opacity:0;pointer-events:none";
        document.body.appendChild(input);
        input.select();
        const ok = document.execCommand("copy");
        input.remove();
        if (!ok) throw new Error("Clipboard unavailable");
      }
      setCopied(true);
      clearTimeout(timeout.current);
      timeout.current = setTimeout(() => setCopied(false), 2000);
    } catch {
      notify("剪贴板不可用，请在右侧网络诊断中手动复制邀请码。");
    }
  }

  return (
    <button
      type="button"
      className={`btn ${compact ? "btn-subtle btn-sm" : "btn-subtle btn-full"}`}
      onClick={() => void copy()}
      disabled={!ticket}
    >
      {copied ? <Check size={13} /> : <Copy size={13} />}
      {copied ? "已复制" : "复制邀请码"}
    </button>
  );
}

export function virtualIp(address: string | null | undefined): string {
  if (!address) return "—";
  if (address.startsWith("[")) return address.slice(1, address.indexOf("]"));
  return address.split(":")[0];
}

export const modeLabels = {
  easytier: "EasyTier",
  tailscale: "Tailscale",
  docker: "Docker SFU",
} as const;

export function topologyLabel(mode: string): string {
  const value = mode.toLowerCase();
  if (value.includes("docker") || value.includes("sfu")) return "Docker SFU";
  if (value.includes("super") || value.includes("relay")) return "SuperNode 中继";
  if (value.includes("mesh") || value.includes("direct")) return "Mesh 直连";
  return mode || "待连接";
}

export function peerName(peerId: string): string {
  const demoNames: Record<string, string> = { "demo-echo": "Echo", "demo-nova": "Nova", "demo-orbit": "Orbit" };
  return demoNames[peerId] ?? (peerId.length > 14 ? `${peerId.slice(0, 7)}…${peerId.slice(-4)}` : peerId);
}

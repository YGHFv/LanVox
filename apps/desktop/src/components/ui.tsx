import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ButtonHTMLAttributes,
  type CSSProperties,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import { createPortal } from "react-dom";
import { Check, ChevronDown, Copy, LoaderCircle } from "lucide-react";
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

export interface SelectOption {
  value: string;
  label: string;
  hint?: string;
}

export function Select({
  value,
  options,
  onChange,
  disabled = false,
  compact = false,
  ariaLabel,
  id,
  className = "",
}: {
  value: string;
  options: SelectOption[];
  onChange: (value: string) => void;
  disabled?: boolean;
  compact?: boolean;
  ariaLabel?: string;
  id?: string;
  className?: string;
}) {
  const [open, setOpen] = useState(false);
  const [activeIndex, setActiveIndex] = useState(-1);
  const [menuStyle, setMenuStyle] = useState<CSSProperties>({});
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);

  const selectedIndex = Math.max(
    0,
    options.findIndex((o) => o.value === value),
  );
  const selected = options[selectedIndex] ?? options[0];

  const updatePosition = () => {
    const trigger = triggerRef.current;
    if (!trigger) return;
    const rect = trigger.getBoundingClientRect();
    const maxMenuH = 260;
    const spaceBelow = window.innerHeight - rect.bottom - 12;
    const spaceAbove = rect.top - 12;
    const openUp = spaceBelow < Math.min(maxMenuH, options.length * 36 + 12) && spaceAbove > spaceBelow;
    const width = Math.max(rect.width, compact ? 136 : 180);
    const maxLeft = Math.max(8, window.innerWidth - width - 8);
    const left = Math.min(Math.max(8, rect.left), maxLeft);
    const maxHeight = Math.max(100, Math.min(maxMenuH, openUp ? spaceAbove : spaceBelow));

    setMenuStyle(
      openUp
        ? {
            position: "fixed",
            left,
            bottom: window.innerHeight - rect.top + 5,
            width,
            maxHeight,
          }
        : {
            position: "fixed",
            left,
            top: rect.bottom + 5,
            width,
            maxHeight,
          },
    );
  };

  useLayoutEffect(() => {
    if (!open) return;
    updatePosition();
    setActiveIndex(selectedIndex);
  }, [open, options.length]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (triggerRef.current?.contains(target) || menuRef.current?.contains(target)) return;
      setOpen(false);
    };
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopPropagation();
        setOpen(false);
        triggerRef.current?.focus();
      }
    };
    const onScrollOrResize = (event: Event) => {
      if (event.type === "scroll" && menuRef.current?.contains(event.target as Node | null)) return;
      updatePosition();
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    document.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("resize", onScrollOrResize);
    window.addEventListener("scroll", onScrollOrResize, true);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
      document.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("resize", onScrollOrResize);
      window.removeEventListener("scroll", onScrollOrResize, true);
    };
  }, [open]);

  function handleTriggerKeyDown(event: KeyboardEvent<HTMLButtonElement>) {
    if (disabled) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (!open) {
        setOpen(true);
        return;
      }
      const delta = event.key === "ArrowDown" ? 1 : -1;
      setActiveIndex((prev) => (prev + delta + options.length) % options.length);
    } else if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      if (open && activeIndex >= 0 && options[activeIndex]) {
        onChange(options[activeIndex].value);
        setOpen(false);
      } else {
        setOpen((v) => !v);
      }
    }
  }

  const portalHost = triggerRef.current?.closest("dialog") ?? document.body;

  return (
    <>
      <button
        ref={triggerRef}
        id={id}
        type="button"
        role="combobox"
        aria-label={ariaLabel}
        aria-expanded={open}
        aria-haspopup="listbox"
        disabled={disabled}
        className={`lv-select-trigger ${compact ? "is-compact" : ""} ${open ? "is-open" : ""} ${className}`}
        onClick={() => setOpen((v) => !v)}
        onKeyDown={handleTriggerKeyDown}
      >
        <span className="lv-select-value">{selected?.label ?? ""}</span>
        <ChevronDown size={compact ? 12 : 14} className={`lv-select-chevron ${open ? "is-open" : ""}`} />
      </button>

      {open &&
        createPortal(
          <div ref={menuRef} className="lv-select-menu" role="listbox" style={menuStyle}>
            {options.map((opt, idx) => {
              const isSelected = opt.value === value;
              const isFocused = idx === activeIndex;
              return (
                <button
                  key={opt.value}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  className={`lv-select-option ${isSelected ? "is-selected" : ""} ${isFocused ? "is-focused" : ""}`}
                  onMouseEnter={() => setActiveIndex(idx)}
                  onClick={() => {
                    onChange(opt.value);
                    setOpen(false);
                    triggerRef.current?.focus();
                  }}
                >
                  <span className="lv-select-option-text">
                    <span className="lv-select-option-label">{opt.label}</span>
                    {opt.hint && <small className="lv-select-option-hint">{opt.hint}</small>}
                  </span>
                  {isSelected && <Check size={13} className="lv-select-check" />}
                </button>
              );
            })}
          </div>,
          portalHost,
        )}
    </>
  );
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
  if (value.includes("docker") || value.includes("sfu")) return "建议 SFU（尚未切流）";
  if (value.includes("super") || value.includes("relay")) return "建议 SuperNode（尚未切流）";
  if (value.includes("mesh") || value.includes("direct")) return "Mesh 直连";
  return mode || "待连接";
}

export function peerName(peerId: string): string {
  const remote = useLanVoxStore.getState().snapshot.peers.find((peer) => peer.peer_id === peerId);
  if (remote?.display_name) return remote.display_name;
  const demoNames: Record<string, string> = { "demo-echo": "Echo", "demo-nova": "Nova", "demo-orbit": "Orbit" };
  return demoNames[peerId] ?? (peerId.length > 14 ? `${peerId.slice(0, 7)}…${peerId.slice(-4)}` : peerId);
}

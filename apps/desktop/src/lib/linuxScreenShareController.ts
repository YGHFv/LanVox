import { compareLinuxSequence, parseLinuxScreenShareStatus, type LinuxScreenShareStatus, type LinuxSharePort } from "./linuxScreenShare";

export interface LinuxShareView {
  status: LinuxScreenShareStatus | null;
  availability: "checking" | "available" | "unsupported" | "uncertain";
  startPending: boolean;
  stopPending: boolean;
  stopWanted: boolean;
  canStart: boolean;
  canStop: boolean;
}

// These two terminal facts settle a reservation for ordering only. not_started
// proves no original dispatch; it never asserts worker/media join or permission.
function reservationSettled(status: LinuxScreenShareStatus | null): boolean {
  return status?.cleanup === "confirmed" || status?.cleanup === "not_started";
}

/** Presentation coordinator only. The native manager owns permission and cleanup. */
export class LinuxScreenShareController {
  private tail: Promise<void> = Promise.resolve();
  private listeners = new Set<() => void>();
  private current: LinuxScreenShareStatus | null = null;
  private currentScope: string | null = null;
  private scope: string | null = null;
  private epoch = 0;
  private availability: LinuxShareView["availability"] = "checking";
  private owned: { operation: string; instance: string } | null = null;
  private retiringOperation: string | null = null;
  // Manager IDs strictly increase within an instance. Keep one bounded floor
  // across scopes/idle/confirmed cleanup so an older successor cannot reappear.
  private highestOperation: string | null = null;
  // One bounded original-operation latch: stopping cannot erase observed dispatch.
  private observedDispatchedOperation: string | null = null;
  private poisoned = false;
  private startPending = false;
  private stopPending = false;
  private stopQueued = false;
  private refreshPending = false;
  private stopWanted = false;
  private autoStopPending = false;

  constructor(private readonly port: LinuxSharePort) {}

  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  }
  private emit(): void { this.listeners.forEach(listener => listener()); }
  snapshot(): LinuxShareView {
    // Callers receive copies, never a mutable reference to trusted state.
    const status = this.currentScope === this.scope && this.scope !== null && this.current ? { ...this.current } : null;
    return { status, availability: this.availability, startPending: this.startPending, stopPending: this.stopPending,
      stopWanted: this.stopWanted,
      canStart: !this.poisoned && this.availability === "available" && !this.startPending && !this.stopQueued && !this.stopPending &&
        !this.stopWanted && status?.can_start === true,
      canStop: this.startPending || this.owned !== null && (this.availability === "uncertain" || !reservationSettled(this.current) || this.stopWanted) };
  }
  private ordered(action: () => Promise<void>): Promise<void> {
    const result = this.tail.then(action);
    this.tail = result.catch(() => {});
    return result;
  }
  private uncertain(): void {
    this.availability = this.poisoned || this.owned || this.startPending || this.stopWanted ? "uncertain" : "unsupported";
    // No field of the last validated operation or cleanup is reset on error.
    this.emit();
  }
  private apply(value: unknown, scope: string | null, epoch: number): boolean {
    const next = parseLinuxScreenShareStatus(value);
    if (!next) throw new Error("linux_share_invalid_status");
    if (this.current) {
      if (next.instance_id !== this.current.instance_id) {
        this.poisoned = true;
        throw new Error("linux_share_instance_changed");
      }
      const order = compareLinuxSequence(next.sequence, this.current.sequence);
      if (order < 0) return false;
      if (order === 0 && JSON.stringify(next) !== JSON.stringify(this.current)) {
        this.poisoned = true;
        throw new Error("linux_share_sequence_conflict");
      }
      if (next.operation_id !== this.current.operation_id && this.current.operation_id !== null &&
          (this.poisoned || !reservationSettled(this.current) || this.current.cleanup === "not_started" && next.operation_id === null)) {
        this.poisoned = true;
        throw new Error("linux_share_unretired_operation");
      }
      if (next.operation_id !== null && next.operation_id === this.current.operation_id && this.current.cleanup !== "confirmed" &&
          next.cleanup !== "confirmed" && next.context_id !== this.current.context_id) {
        this.poisoned = true;
        throw new Error("linux_share_operation_context_changed");
      }
    }
    if (next.cleanup === "not_started" && (this.poisoned || !this.current ||
        next.operation_id !== this.current.operation_id || next.context_id !== this.current.context_id ||
        this.observedDispatchedOperation === next.operation_id ||
        !(["preparing", "stopping"].includes(this.current.phase) ||
          this.current.phase === "stopped" && this.current.cleanup === "not_started"))) {
      this.poisoned = true;
      throw new Error("linux_share_unproven_not_started");
    }
    if (this.current?.cleanup === "not_started" && next.operation_id === this.current.operation_id &&
        (next.phase !== "stopped" || next.cleanup !== "not_started" || next.context_id !== this.current.context_id)) {
      this.poisoned = true;
      throw new Error("linux_share_not_started_changed");
    }
    if (next.operation_id !== null && this.retiringOperation === next.operation_id &&
        !["stopping", "stopped", "failed", "blocked"].includes(next.phase)) {
      this.poisoned = true;
      throw new Error("linux_share_operation_revived");
    }
    if (next.operation_id !== null && next.operation_id !== this.current?.operation_id &&
        this.highestOperation !== null && compareLinuxSequence(next.operation_id, this.highestOperation) <= 0) {
      this.poisoned = true;
      throw new Error("linux_share_operation_reused");
    }
    // Update only after every validation guard accepted the whole snapshot.
    // Repeated current-operation facts do not allocate another reservation.
    if (next.operation_id !== null && (this.highestOperation === null || compareLinuxSequence(next.operation_id, this.highestOperation) > 0)) {
      this.highestOperation = next.operation_id;
    }
    if (next.operation_id !== this.current?.operation_id) this.observedDispatchedOperation = null;
    if (next.operation_id !== null && (["waiting_format", "waiting_frame", "active"].includes(next.phase) || next.publication !== "none")) {
      this.observedDispatchedOperation = next.operation_id;
    }
    this.current = next;
    // An old scope's result may retain/cancel original custody, never repaint a new room.
    this.currentScope = epoch === this.epoch && scope === this.scope ? scope : null;
    if (next.operation_id !== null) this.owned = { operation: next.operation_id, instance: next.instance_id };
    else if (next.phase === "idle" && next.cleanup === "no_operation") this.owned = null;
    if (next.operation_id !== null && ["stopping", "stopped", "failed", "blocked"].includes(next.phase)) this.retiringOperation = next.operation_id;
    if (next.cleanup === "unconfirmed" || next.phase === "blocked") this.poisoned = true;
    if (next.phase === "idle" && next.cleanup === "no_operation" ||
        ["stopped", "failed"].includes(next.phase) && reservationSettled(next)) {
      this.stopWanted = false;
      this.autoStopPending = false;
    }
    this.availability = this.poisoned ? "uncertain" : next.supported ? "available" : "unsupported";
    this.emit();
    return true;
  }
  setScope(scope: string | null): void {
    if (this.scope === scope) return;
    this.scope = scope;
    ++this.epoch;
    this.currentScope = null;
    if (this.startPending || this.owned && !reservationSettled(this.current)) void this.stop();
    this.emit();
  }
  refresh(explicit = false): Promise<void> {
    if (this.scope === null || this.refreshPending || this.startPending || this.stopQueued || this.stopPending ||
        !explicit && ["unsupported", "uncertain"].includes(this.availability)) return Promise.resolve();
    const scope = this.scope, epoch = this.epoch;
    this.refreshPending = true;
    return this.ordered(async () => {
      try {
        if (epoch !== this.epoch || scope !== this.scope) return;
        const next = await this.port.status();
        if (epoch !== this.epoch || scope !== this.scope) return;
        const accepted = this.apply(next, scope, epoch);
        if (accepted && this.autoStopPending && this.stopWanted && this.owned) await this.performStop(scope, epoch);
      } catch { if (epoch === this.epoch && scope === this.scope) this.uncertain(); }
      finally { this.refreshPending = false; this.emit(); }
    });
  }
  start(fps: 15, canInvoke: () => boolean = () => true): Promise<void> {
    const original = this.current, scope = this.scope, epoch = this.epoch;
    if (!this.snapshot().canStart || !original?.context_id || scope === null || fps !== 15) return Promise.resolve();
    this.startPending = true;
    this.emit();
    return this.ordered(async () => {
      let invoked = false;
      try {
        if (!canInvoke() || epoch !== this.epoch || scope !== this.scope || this.stopWanted || this.poisoned || this.current?.sequence !== original.sequence ||
            this.current.instance_id !== original.instance_id || this.current.context_id !== original.context_id || !this.current.can_start) return;
        invoked = true;
        const next = parseLinuxScreenShareStatus(await this.port.start({ context_id: original.context_id!,
          instance_id: original.instance_id, expected_sequence: original.sequence,
          max_width: 1920, max_height: 1080, target_fps: fps }));
        if (!next || next.instance_id !== original.instance_id || next.context_id !== original.context_id || next.operation_id === null ||
            compareLinuxSequence(next.sequence, original.sequence) <= 0) throw new Error("linux_share_invalid_reservation");
        this.apply(next, scope, epoch);
        if (epoch !== this.epoch || scope !== this.scope) this.stopWanted = true;
        if (this.stopWanted) await this.performStop(scope, epoch);
      } catch { this.uncertain(); }
      finally {
        this.startPending = false;
        // A locally cancelled queued action never crossed IPC; no cleanup is invented.
        if (!invoked && (!this.owned || reservationSettled(this.current))) {
          this.stopWanted = false;
          this.autoStopPending = false;
        }
        this.emit();
      }
    });
  }
  stop(): Promise<void> {
    // Healthy same-operation never-dispatched terminal is already stopped.
    // A poisoned controller still retains its exact stop retry identity.
    if (!this.poisoned && this.availability === "available" && this.current?.cleanup === "not_started" &&
        this.owned?.operation === this.current.operation_id && this.owned.instance === this.current.instance_id) {
      this.stopWanted = false;
      this.autoStopPending = false;
      this.emit();
      return Promise.resolve();
    }
    this.stopWanted = true;
    if (this.owned && !reservationSettled(this.current)) this.retiringOperation = this.owned.operation;
    this.emit();
    // A pending start consumes the intent after its exact reservation reply.
    if (this.startPending || !this.owned) {
      this.autoStopPending = true;
      return Promise.resolve();
    }
    if (this.stopQueued || this.stopPending) return Promise.resolve();
    const scope = this.scope, epoch = this.epoch;
    this.stopQueued = true;
    this.emit();
    return this.ordered(async () => {
      try { await this.performStop(scope, epoch); }
      catch { this.uncertain(); }
      finally { this.stopQueued = false; this.emit(); }
    });
  }
  private async performStop(scope: string | null, epoch: number): Promise<void> {
    const owned = this.owned;
    if (!owned) return;
    this.autoStopPending = false;
    this.retiringOperation = owned.operation;
    this.stopPending = true;
    this.emit();
    try {
      const next = parseLinuxScreenShareStatus(await this.port.stop(owned.operation, owned.instance));
      if (!next || next.instance_id !== owned.instance || next.operation_id !== owned.operation) throw new Error("linux_share_invalid_stop");
      this.apply(next, scope, epoch);
    } finally { this.stopPending = false; this.emit(); }
  }
}

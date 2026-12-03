// The phone's connection to ONE paired host: pairing, the per-connection
// handshake, and sealed frames (`crypto.ts`; the host's side is
// `src-tauri/src/remote/`). The phone keeps one of these per host it is
// paired with (`hosts.ts`), all connected at once.

import { b64, newKey, pairProof, phoneHandshake, publicOf, unb64, type Channel } from "./crypto";
import type { Pairing } from "./hosts";

function deviceName(): string {
  const ua = navigator.userAgent;
  if (/iPhone/.test(ua)) return "iPhone";
  if (/iPad/.test(ua)) return "iPad";
  if (/Android/.test(ua)) return "Android";
  return "Browser";
}

export type LinkState =
  | "unpaired" // the host refused us (removed, or a stale QR code): forget it
  | "connecting"
  | "pairing"
  | "online"
  | "mac-offline" // the host isn't in its relay room
  | "offline";

export class Link {
  state: LinkState = "connecting";
  /** Why the host refused us, if it did. */
  refusal: string | null = null;

  private ws: WebSocket | null = null;
  private ch: Channel | null = null;
  private eph: Uint8Array | null = null;
  private retry = 1000;
  private closed = false;
  /** Why the pair request was refused, while a handshake checks whether
   *  the host took us anyway. */
  private pairRefusal: string | null = null;

  /**
   * @param pairing this host's keys; mutated (`paired`) and saved through `onSave`
   * @param oneTime the QR code's one-time secret, while a pairing is in flight
   */
  constructor(
    readonly pairing: Pairing,
    private oneTime: Uint8Array | null,
    private onState: (link: Link) => void,
    private onMessage: (msg: any) => void,
    private onSave: () => void,
  ) {
    this.connect();
  }

  get host(): string {
    return this.pairing.host;
  }

  /** Stop for good: the host was removed from this phone. */
  close() {
    this.closed = true;
    this.ch = null;
    this.ws?.close();
  }

  private set(state: LinkState) {
    this.state = state;
    this.onState(this);
  }

  private raw(data: unknown) {
    this.ws?.send(JSON.stringify({ data }));
  }

  /** Send a request to the host, sealed. Dropped if not connected. */
  send(msg: unknown) {
    if (!this.ch) return;
    this.raw({ t: "sealed", c: this.ch.seal(new TextEncoder().encode(JSON.stringify(msg))) });
  }

  private connect() {
    if (this.closed) return;
    const p = this.pairing;
    const scheme = location.protocol === "https:" ? "wss" : "ws";
    const ws = new WebSocket(`${scheme}://${location.host}/ws/client?host=${encodeURIComponent(p.host)}`);
    this.ws = ws;
    this.ch = null;
    this.set("connecting");
    ws.onmessage = (e) => {
      let msg: any;
      try {
        msg = JSON.parse(e.data);
      } catch {
        return;
      }
      if (msg.event === "host") {
        this.ch = null;
        if (msg.online) this.begin();
        else this.set("mac-offline");
        return;
      }
      if (msg.data) this.onData(msg.data);
    };
    ws.onclose = () => {
      if (this.ws !== ws || this.closed) return;
      this.ch = null;
      if (this.state === "unpaired") return;
      this.set("offline");
      setTimeout(() => this.connect(), this.retry);
      this.retry = Math.min(this.retry * 2, 10000);
    };
  }

  /** The host is reachable: pair first if we have a fresh QR, then handshake. */
  private begin() {
    const p = this.pairing;
    if (!p.paired && this.oneTime) {
      this.set("pairing");
      const dp = publicOf(unb64(p.devSecret));
      this.raw({
        t: "pair",
        dev: p.dev,
        dp: b64(dp),
        name: deviceName(),
        proof: b64(pairProof(this.oneTime, p.dev, dp)),
      });
      return;
    }
    this.eph = newKey();
    this.raw({ t: "hs", dev: p.dev, ep: b64(publicOf(this.eph)) });
  }

  private onData(d: any) {
    const p = this.pairing;
    switch (d.t) {
      case "paired":
        p.paired = true;
        this.oneTime = null;
        this.onSave();
        this.begin();
        break;
      case "hs":
        if (!p.paired) {
          // Accepted on an earlier try: the handshake is the proof.
          p.paired = true;
          this.pairRefusal = null;
          this.onSave();
        }
        this.ch = phoneHandshake(this.eph!, unb64(p.devSecret), unb64(p.hostPub), unb64(d.eh));
        this.eph = null;
        this.retry = 1000;
        this.refusal = null;
        this.set("online");
        this.send({ t: "hello" });
        break;
      case "sealed": {
        const plain = this.ch?.open(d.c);
        if (!plain) {
          // Out of step with the host: start this connection over.
          this.ws?.close();
          return;
        }
        this.onMessage(JSON.parse(new TextDecoder().decode(plain)));
        break;
      }
      case "denied":
        if (d.why === "bad frame") {
          this.ws?.close();
          return;
        }
        // Our pair request was refused, but the host may already have taken
        // this phone on an earlier try (a reload landed between its "paired"
        // and our hearing it, so the secret was spent). Our key is the same:
        // try a normal handshake once before giving up.
        if (this.oneTime) {
          this.oneTime = null;
          this.pairRefusal = d.why;
          this.begin();
          return;
        }
        if (this.pairRefusal && d.why === "not paired") d.why = this.pairRefusal;
        // Not paired, removed on the host, or a stale QR code: the app
        // forgets this host (and only this one).
        this.refusal = d.why;
        this.oneTime = null;
        this.closed = true;
        this.set("unpaired");
        this.ws?.close();
        break;
    }
  }
}

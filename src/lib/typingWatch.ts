// The clockwork of `typing.ts`, by itself so `typingWatch.test.mjs` can drive it:
// which typed batches a remote host has not answered, and whether a mirror shows
// less than its host had printed when it answered.

/** No answer for this long: not delivered, as far as we know. */
export const ANSWER_MS = 5_000;
/** The host's output is ahead and the mirror has not moved for this long. */
export const STALE_MS = 3_000;
/** Still behind this soon after subscribing again: the link is the problem. */
export const AGAIN_MS = 10_000;

interface Row {
  /** Batches with no answer yet, oldest first. */
  sent: { n: number; at: number }[];
  /** The stream offset the mirror shows; null until its first screen. */
  shown: number | null;
  movedAt: number;
  /** The host's offset, from its newest answer. */
  host: number | null;
  answeredAt: number;
  resubscribedAt: number;
}

export interface Verdict {
  key: string;
  /** `stale`: subscribe again. The other two: reconnect. */
  what: "unanswered" | "stale" | "still-stale";
  facts: string;
}

export class TypingWatch {
  /** Rows with an open mirror: only they hear answers. */
  private rows = new Map<string, Row>();

  opened(key: string): void {
    const old = this.rows.get(key);
    this.rows.set(key, { sent: [], shown: null, movedAt: 0, host: null, answeredAt: 0, resubscribedAt: old?.resubscribedAt ?? -Infinity });
  }

  closed(key: string): void {
    this.rows.delete(key);
  }

  /** Stop judging what was sent so far. */
  forget(key: string): void {
    const r = this.rows.get(key);
    if (!r) return;
    r.sent = [];
    r.host = null;
  }

  sent(key: string, n: number, now: number): void {
    this.rows.get(key)?.sent.push({ n, at: now });
  }

  answered(key: string, n: number, at: number | null, now: number): void {
    const r = this.rows.get(key);
    if (!r) return;
    r.sent = r.sent.filter((s) => s.n > n);
    if (at == null) return;
    r.host = at;
    r.answeredAt = now;
  }

  shows(key: string, at: number, now: number): void {
    const r = this.rows.get(key);
    if (!r) return;
    if (r.shown !== at) r.movedAt = now;
    r.shown = at;
    if (r.host != null && at >= r.host) r.host = null;
  }

  idle(): boolean {
    return ![...this.rows.values()].some((r) => r.sent.length || r.host != null);
  }

  tick(now: number): Verdict[] {
    const out: Verdict[] = [];
    for (const [key, r] of this.rows) {
      const first = r.sent[0];
      if (first && now - first.at >= ANSWER_MS) {
        out.push({ key, what: "unanswered", facts: `${r.sent.length} batches unanswered, the oldest for ${now - first.at} ms, mirror at ${r.shown}` });
        continue;
      }
      if (r.host == null) continue;
      if (r.shown != null && r.shown >= r.host) {
        r.host = null;
        continue;
      }
      // A mirror still opening has shown nothing yet; its screen may be slow.
      if (r.shown == null || now - Math.max(r.movedAt, r.answeredAt) < STALE_MS) continue;
      const facts = `mirror at ${r.shown}, host at ${r.host}, not moved for ${now - r.movedAt} ms`;
      const again = now - r.resubscribedAt < AGAIN_MS;
      r.host = null;
      r.resubscribedAt = now;
      out.push({ key, what: again ? "still-stale" : "stale", facts });
    }
    return out;
  }
}

/** Live Token's last known status per machine (0 = this one, else a remote
 *  host's slot), shared by the bottom bar and the Live Token popup, so a switch
 *  in the popup shows in the bar at once (docs/live-token.md). */
import { derived, get, writable } from "svelte/store";
import { liveTokenGet, liveTokenSwitch, type LiveTokenStatus, type LiveTokenUsage } from "./ipc";
import { activeHost, activeHostOnline } from "./hosts";

/** How often the bar asks again. The popup asks more often while it is open. */
const REFRESH_MS = 60_000;

const statuses = writable<Map<number, LiveTokenStatus>>(new Map());

/** Counts each host's switches: a status asked for before a switch must not
 *  land after it and bring the old account back. */
const switches = new Map<number, number>();
const generation = (host: number) => switches.get(host) ?? 0;

function store(host: number, status: LiveTokenStatus) {
  // Token Manager not answering for a moment is no reason to drop the account.
  if (status.state === "error" && get(statuses).get(host)?.state === "ready") return;
  statuses.update((m) => new Map(m).set(host, status));
}

export async function refreshLiveToken(host: number): Promise<LiveTokenStatus> {
  const asked = generation(host);
  const status = await liveTokenGet(host);
  if (asked === generation(host)) store(host, status);
  return status;
}

export async function switchLiveToken(host: number, id: string): Promise<LiveTokenStatus> {
  switches.set(host, generation(host) + 1);
  try {
    const status = await liveTokenSwitch(host, id);
    store(host, status);
    return status;
  } finally {
    // Also outdates whatever was asked for while the switch was under way.
    switches.set(host, generation(host) + 1);
  }
}

/** The account in use on the machine in front, or null when Live Token isn't
 *  on there (or its account isn't known). */
export const activeLiveToken = derived([statuses, activeHost, activeHostOnline], ([$s, $host, $online]) => {
  const st = $online ? $s.get($host) : undefined;
  if (st?.state !== "ready" || !st.running) return null;
  const account = st.accounts.find((a) => a.id === st.current);
  return account ? { account, usage: st.usage } : null;
});

/** Keep the machine in front up to date. Returns the stop function. */
export function watchLiveToken(): () => void {
  const ask = () => {
    // An unreachable host, or one too old to know the command: keep what we have.
    if (get(activeHostOnline)) void refreshLiveToken(get(activeHost)).catch(() => {});
  };
  // Runs at once, then on every host change and reconnect.
  const front = derived([activeHost, activeHostOnline], ([$h, $on]) => `${$h}:${$on}`);
  const unsubscribe = front.subscribe(ask);
  const timer = setInterval(ask, REFRESH_MS);
  return () => {
    unsubscribe();
    clearInterval(timer);
  };
}

/** The known limits, ready to draw as bars. */
export function limitBars(u: LiveTokenUsage | null): Array<{ key: string; pct: number; hot: boolean; reset: string }> {
  if (!u) return [];
  const windows: Array<[string, number | null, number | null]> = [
    ["5h", u.five_hour, u.five_hour_reset],
    ["7d", u.seven_day, u.seven_day_reset],
  ];
  return windows.flatMap(([key, used, reset]) =>
    used == null ? [] : [{ key, pct: Math.round(used * 100), hot: used > 0.85, reset: resetIn(reset) }],
  );
}

function resetIn(secs: number | null): string {
  if (!secs) return "";
  const m = Math.max(0, Math.round((secs * 1000 - Date.now()) / 60_000));
  if (m < 60) return `resets in ${m}m`;
  if (m < 48 * 60) return `resets in ${Math.round(m / 60)}h`;
  return `resets in ${Math.round(m / 1440)}d`;
}

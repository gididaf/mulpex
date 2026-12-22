/** When a session was saved (unix seconds), as the ⌘L list and the ⌘T offer say it. */
export function savedWhen(secs: number): string {
  if (!secs) return "";
  const d = new Date(secs * 1000);
  const days = Math.floor((Date.now() - d.getTime()) / 86_400_000);
  const time = d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  if (days < 1 && d.getDate() === new Date().getDate()) return `today ${time}`;
  if (days < 2) return `yesterday ${time}`;
  return d.toLocaleDateString([], { day: "numeric", month: "short", year: days > 300 ? "numeric" : undefined });
}

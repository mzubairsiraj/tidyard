/** Humanize bytes exactly like tidyard-core::humanize (binary units). */
export function humanize(bytes: number): string {
  const units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
  let value = Math.abs(bytes);
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const sign = bytes < 0 ? "-" : "";
  return unit === 0
    ? `${sign}${Math.abs(bytes)} B`
    : `${sign}${value.toFixed(1)} ${units[unit]}`;
}

export function signedHumanize(delta: number): string {
  if (delta === 0) return "±0 B";
  return `${delta > 0 ? "+" : "-"}${humanize(Math.abs(delta))}`;
}

export function ageLabel(unixSeconds: number | null): string {
  if (unixSeconds === null) return "unknown";
  const days = Math.floor((Date.now() / 1000 - unixSeconds) / 86400);
  if (days < 0) return "in the future?";
  if (days === 0) return "today";
  if (days === 1) return "1 day ago";
  if (days < 30) return `${days} days ago`;
  if (days < 365) return `${Math.floor(days / 30)} mo ago`;
  return `${(days / 365).toFixed(1)} yr ago`;
}

export function dateLabel(unixSeconds: number): string {
  return new Date(unixSeconds * 1000).toLocaleString();
}

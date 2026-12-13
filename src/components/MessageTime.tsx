export function MessageTime({ timestamp }: { timestamp?: number | null }) {
  if (!timestamp || timestamp <= 0) return null;
  const time = new Date(timestamp);
  if (Number.isNaN(time.getTime())) return null;
  return <time dateTime={time.toISOString()}>{time.toTimeString().slice(0, 5)}</time>;
}

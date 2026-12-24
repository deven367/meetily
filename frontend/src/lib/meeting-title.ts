// Matches the backend default (`Meeting %Y-%m-%d_%H-%M-%S`, local time), e.g. "Meeting 2025-10-03_08-25-23".
export function defaultMeetingTitle(now: Date = new Date()): string {
  const pad = (n: number) => String(n).padStart(2, '0');
  const date = `${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}`;
  const time = `${pad(now.getHours())}-${pad(now.getMinutes())}-${pad(now.getSeconds())}`;
  return `Meeting ${date}_${time}`;
}

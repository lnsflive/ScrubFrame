export function displayTime(seconds: number, precision: boolean) {
  const milliseconds = Math.round(Math.max(0, seconds) * 1000);
  const hours = Math.floor(milliseconds / 3_600_000);
  const minutes = Math.floor(milliseconds / 60_000) % 60;
  const remainder = Math.floor(milliseconds / 1000) % 60;
  const clock = [minutes, remainder].map(part => String(part).padStart(2, "0")).join(":");
  const fraction = precision ? `.${String(milliseconds % 1000).padStart(3, "0")}` : "";
  return `${hours ? `${hours}:` : ""}${clock}${fraction}`;
}

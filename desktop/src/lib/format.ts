export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unitIdx = 0;
  while (value >= 1024 && unitIdx < units.length - 1) {
    value /= 1024;
    unitIdx += 1;
  }
  return unitIdx === 0 ? `${bytes} B` : `${value.toFixed(1)} ${units[unitIdx]}`;
}

export function formatRatio(ratio: number | null): string {
  if (ratio === null || !Number.isFinite(ratio)) return "-";
  return `${ratio.toFixed(1)}%`;
}

export function formatElapsed(ms: number): string {
  const totalSec = Math.max(0, Math.floor(ms / 1000));
  const mins = Math.floor(totalSec / 60);
  const secs = totalSec % 60;
  const tenths = Math.floor((ms % 1000) / 100);
  if (mins > 0) {
    return `${mins}:${String(secs).padStart(2, "0")}`;
  }
  return `${secs}.${tenths}s`;
}

export function formatDurationHms(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms) || ms < 0) {
    return "--:--:--";
  }
  const totalSec = Math.max(0, Math.floor(ms / 1000));
  const hrs = Math.floor(totalSec / 3600);
  const mins = Math.floor((totalSec % 3600) / 60);
  const secs = totalSec % 60;
  return `${String(hrs).padStart(2, "0")}:${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
}

export function formatSpeed(mbPerSec: number): string {
  if (!Number.isFinite(mbPerSec) || mbPerSec <= 0) return "0.0 MB/s";
  return `${mbPerSec.toFixed(1)} MB/s`;
}

export function basename(path: string): string {
  const clean = path.replace(/[\\/]+$/, "");
  const parts = clean.split(/[\\/]/);
  return parts[parts.length - 1] || clean;
}

export function dirname(path: string): string {
  const clean = path.replace(/[\\/]+$/, "");
  const idx = Math.max(clean.lastIndexOf("/"), clean.lastIndexOf("\\"));
  if (idx <= 0) return clean;
  if (idx === 2 && clean[1] === ":") return `${clean.slice(0, 3)}`;
  return clean.slice(0, idx);
}

export function stripArchiveExtension(fileName: string): string {
  const lower = fileName.toLowerCase();
  for (const ext of [
    ".tar.gz",
    ".tar.zst",
    ".tar.xz",
    ".tar.bz2",
    ".txz",
    ".tbz2",
    ".tgz",
    ".tzst",
    ".zip",
    ".7z",
    ".rar",
    ".tar",
    ".gz",
    ".zst",
    ".xz",
    ".bz2",
    ".iso",
    ".cab",
    ".msi",
    ".wim",
  ]) {
    if (lower.endsWith(ext) && fileName.length > ext.length) {
      return fileName.slice(0, fileName.length - ext.length);
    }
  }
  return fileName;
}

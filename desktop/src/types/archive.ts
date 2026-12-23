export type ArchiveFormat =
  | "zip"
  | "seven_z"
  | "rar"
  | "tar"
  | "tar_gz"
  | "tar_zst"
  | "tar_xz"
  | "tar_bz2"
  | "gz"
  | "zst"
  | "xz"
  | "bz2"
  | "iso"
  | "cab"
  | "msi"
  | "wim";

export type CompressionLevel = "store" | "fast" | "normal" | "maximum";

export type ThemeMode = "light" | "dark" | "gray";
export type DensityMode = "compact" | "standard" | "comfortable";

export interface ArchiveEntry {
  path: string;
  name: string;
  parent: string;
  isDir: boolean;
  size: number;
  compressedSize: number | null;
  ratio: number | null;
  modified: string | null;
  encrypted: boolean;
  method: string | null;
  crc32: number | null;
}

export interface ArchiveListing {
  archivePath: string;
  format: ArchiveFormat;
  formatLabel: string;
  archiveSize: number;
  totalUncompressed: number;
  totalCompressed: number;
  entryCount: number;
  folderCount: number;
  hasEncryptedEntries: boolean;
  entries: ArchiveEntry[];
}

export type ExtractTarget =
  | { mode: "here" }
  | { mode: "to_folder" }
  | { mode: "custom"; path: string };

export interface ExtractOptions {
  archivePath: string;
  target: ExtractTarget;
  password: string | null;
  selectedEntries: string[];
  existing: "fail" | "replace" | "skip" | "keep_both";
}

export interface CreateOptions {
  inputs: string[];
  outputPath: string;
  format: ArchiveFormat;
  level: CompressionLevel;
  password: string | null;
  threads: number;
  overwrite?: boolean;
}

export interface ProgressEvent {
  operation: string;
  currentFile: string;
  filesDone: number;
  filesTotal: number;
  bytesDone: number;
  bytesTotal: number;
  elapsedMs: number;
  etaMs: number | null;
  speedMbS: number;
  percent: number;
  paused: boolean;
}

export type StartupAction =
  | { kind: "extractHere"; archivePath: string }
  | { kind: "extractToFolder"; archivePath: string }
  | { kind: "createZip"; outputPath: string; inputs: string[] };

export interface OperationSummary {
  outputPath: string;
  format: ArchiveFormat;
  filesProcessed: number;
  bytesProcessed: number;
  elapsedMs: number;
  averageSpeedMbS: number;
  warnings: string[];
}

export interface TestSummary {
  archivePath: string;
  format: ArchiveFormat;
  filesTested: number;
  bytesVerified: number;
  elapsedMs: number;
  ok: boolean;
}

export type PreviewContent =
  | {
      kind: "text";
      text: string;
      language: string;
      truncated: boolean;
      total_size: number;
    }
  | {
      kind: "image";
      mime: string;
      base64_data: string;
      size: number;
    }
  | {
      kind: "binary";
      size: number;
      hex_head: string;
      message: string;
    };

export interface JobProgressPayload {
  jobId: number;
  progress: ProgressEvent;
}

export interface JobFinishedPayload {
  jobId: number;
  ok: boolean;
  cancelled: boolean;
  summary: OperationSummary | null;
  testSummary: TestSummary | null;
  error: string | null;
  errorCode: string | null;
}

export interface DiskItem {
  path: string;
  name: string;
  isDir: boolean;
  size: number;
  isArchive: boolean;
  modified: string | null;
}

export interface QuickPlace {
  id: string;
  label: string;
  path: string;
}

export interface ContextMenuStatus {
  supported: boolean;
  enabled: boolean;
  executable: string | null;
}

export interface UpdateInfo {
  currentVersion: string;
  latestVersion: string;
  updateAvailable: boolean;
  releaseUrl: string;
}

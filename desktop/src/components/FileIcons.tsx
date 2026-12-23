interface FileIconProps {
  name: string;
  isDir?: boolean;
  size?: number;
  className?: string;
}

interface PaletteTone {
  body: string;
  deep: string;
  band: string;
  ink: string;
  label: string;
}

// Arke-inspired harmonious OKLCH-balanced flat tones per file category & archive format
const FORMAT_TONES: Record<string, PaletteTone> = {
  zip: { body: "#f7caa4", deep: "#df8b4a", band: "#c2410c", ink: "#ffffff", label: "ZIP" },
  rar: { body: "#e6c3f3", deep: "#b26dd1", band: "#7e22ce", ink: "#ffffff", label: "RAR" },
  "7z": { body: "#b9e6c7", deep: "#58b878", band: "#15803d", ink: "#ffffff", label: "7Z" },
  tar: { body: "#e5d5b5", deep: "#c4a46c", band: "#855f23", ink: "#ffffff", label: "TAR" },
  gz: { body: "#bee3f8", deep: "#63b3ed", band: "#0369a1", ink: "#ffffff", label: "GZ" },
  zst: { body: "#fde68a", deep: "#eab308", band: "#a16207", ink: "#291a03", label: "ZST" },
  code: { body: "#c7d2fe", deep: "#818cf8", band: "#3730a3", ink: "#ffffff", label: "SRC" },
  doc: { body: "#bfdbfe", deep: "#60a5fa", band: "#1d4ed8", ink: "#ffffff", label: "DOC" },
  img: { body: "#fbcfe8", deep: "#f472b6", band: "#be185d", ink: "#ffffff", label: "IMG" },
  data: { body: "#ccfbf1", deep: "#2dd4bf", band: "#0f766e", ink: "#ffffff", label: "DAT" },
  bin: { body: "#e2e8f0", deep: "#94a3b8", band: "#475569", ink: "#ffffff", label: "BIN" },
};

export function AppMark({ size = 20 }: { size?: number }) {
  return (
    <img
      src="/icon.png"
      width={size}
      height={size}
      alt=""
      aria-hidden="true"
      className="shrink-0 object-contain select-none"
      draggable={false}
    />
  );
}

export function FileTypeIcon({ name, isDir = false, size = 16, className }: FileIconProps) {
  if (isDir) {
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 16 16"
        fill="none"
        className={className}
        aria-hidden="true"
      >
        <path
          d="M1.5 3.5C1.5 2.67 2.17 2 3 2H6.1L7.6 3.5H13C13.83 3.5 14.5 4.17 14.5 5V12.5C14.5 13.33 13.83 14 13 14H3C2.17 14 1.5 13.33 1.5 12.5V3.5Z"
          fill="#eab308"
        />
        <path
          d="M1.5 5.2H14.5V12.5C14.5 13.33 13.83 14 13 14H3C2.17 14 1.5 13.33 1.5 12.5V5.2Z"
          fill="#facc15"
        />
      </svg>
    );
  }

  const tone = resolveTone(name);

  if (size <= 20) {
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 16 16"
        fill="none"
        className={className}
        aria-hidden="true"
      >
        <path
          d="M3 1.5H10L13.5 5V13.5C13.5 14.05 13.05 14.5 12.5 14.5H3.5C2.95 14.5 2.5 14.05 2.5 13.5V2.5C2.5 1.95 2.95 1.5 3 1.5Z"
          fill={tone.body}
        />
        <path d="M10 1.5L13.5 5H10.5C10.22 5 10 4.78 10 4.5V1.5Z" fill={tone.deep} />
        <rect x="2.5" y="8" width="11" height="5" rx="1" fill={tone.band} />
        <text
          x="8"
          y="11.7"
          textAnchor="middle"
          fill={tone.ink}
          fontSize="4.1"
          fontWeight="700"
          fontFamily="var(--rr-font-mono)"
        >
          {tone.label}
        </text>
      </svg>
    );
  }

  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 48 48"
      fill="none"
      className={className}
      aria-hidden="true"
    >
      <path
        d="M9 5H30L39 14V41C39 42.66 37.66 44 36 44H12C10.34 44 9 42.66 9 41V5Z"
        fill={tone.body}
      />
      <path d="M30 5L39 14H31.5C30.67 14 30 13.33 30 12.5V5Z" fill={tone.deep} />
      <rect x="9" y="24" width="30" height="14" rx="2.5" fill={tone.band} />
      <text
        x="24"
        y="33.5"
        textAnchor="middle"
        fill={tone.ink}
        fontSize="9"
        fontWeight="700"
        fontFamily="var(--rr-font-mono)"
      >
        {tone.label}
      </text>
    </svg>
  );
}

function resolveTone(name: string): PaletteTone {
  const lower = name.toLowerCase();
  if (lower.endsWith(".zip")) return FORMAT_TONES.zip;
  if (lower.endsWith(".rar")) return FORMAT_TONES.rar;
  if (lower.endsWith(".7z")) return FORMAT_TONES["7z"];
  if (lower.endsWith(".tar") || lower.endsWith(".tar.gz") || lower.endsWith(".tgz")) {
    return FORMAT_TONES.tar;
  }
  if (lower.endsWith(".gz")) return FORMAT_TONES.gz;
  if (lower.endsWith(".zst") || lower.endsWith(".zstd") || lower.endsWith(".tar.zst")) {
    return FORMAT_TONES.zst;
  }
  const ext = lower.split(".").pop() || "";
  if (["rs", "ts", "tsx", "js", "jsx", "py", "go", "c", "cpp", "h", "sh", "ps1"].includes(ext)) {
    return FORMAT_TONES.code;
  }
  if (["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "ico", "avif"].includes(ext)) {
    return FORMAT_TONES.img;
  }
  if (["json", "toml", "yaml", "yml", "xml", "csv", "sql", "ini", "lock"].includes(ext)) {
    return FORMAT_TONES.data;
  }
  if (["md", "txt", "pdf", "doc", "docx", "log", "license"].includes(ext)) {
    return FORMAT_TONES.doc;
  }
  return FORMAT_TONES.bin;
}

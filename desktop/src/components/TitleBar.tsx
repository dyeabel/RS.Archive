import React from "react";
import {
  ArrowLeft,
  ArrowRight,
  ArrowUp,
  Minus,
  Moon,
  Search,
  Settings,
  Square,
  Sun,
  Contrast,
  X,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { Keycap, SimpleTooltip } from "@/components/ui/primitives";
import { AppMark } from "@/components/FileIcons";
import { windowControls } from "@/lib/tauri";
import type { ThemeMode } from "@/types/archive";

interface TitleBarProps {
  canBack: boolean;
  canForward: boolean;
  canUp: boolean;
  onBack: () => void;
  onForward: () => void;
  onUp: () => void;
  searchQuery: string;
  onSearchChange: (q: string) => void;
  searchInputRef: React.RefObject<HTMLInputElement | null>;
  theme: ThemeMode;
  onCycleTheme: () => void;
  onOpenSettings: () => void;
  updateAvailableVersion?: string | null;
}

export function TitleBar({
  canBack,
  canForward,
  canUp,
  onBack,
  onForward,
  onUp,
  searchQuery,
  onSearchChange,
  searchInputRef,
  theme,
  onCycleTheme,
  onOpenSettings,
  updateAvailableVersion,
}: TitleBarProps) {
  const themeLabel =
    theme === "light" ? "Theme: Light" : theme === "dark" ? "Theme: Dark" : "Theme: Soft Gray";

  return (
    <header
      data-tauri-drag-region
      onDoubleClick={(e) => {
        if ((e.target as HTMLElement).closest("button, input")) return;
        windowControls.toggleMaximize();
      }}
      className="flex h-12 shrink-0 items-center justify-between gap-3 px-2 select-none"
    >
      {/* Left: Brand + Explorer navigation */}
      <div className="flex items-center gap-1.5" data-tauri-drag-region>
        <div className="flex items-center gap-2 px-2" data-tauri-drag-region>
          <AppMark size={18} />
          <span className="text-[13px] font-semibold tracking-tight text-foreground">
            RS.Archive
          </span>
        </div>

        <div className="ml-1 flex items-center gap-0.5">
          <SimpleTooltip content="Back (Alt+Left)">
            <Button
              variant="ghost"
              size="icon"
              disabled={!canBack}
              onClick={onBack}
              aria-label="Back"
            >
              <ArrowLeft />
            </Button>
          </SimpleTooltip>
          <SimpleTooltip content="Forward (Alt+Right)">
            <Button
              variant="ghost"
              size="icon"
              disabled={!canForward}
              onClick={onForward}
              aria-label="Forward"
            >
              <ArrowRight />
            </Button>
          </SimpleTooltip>
          <SimpleTooltip content="Up one folder (Backspace)">
            <Button
              variant="ghost"
              size="icon"
              disabled={!canUp}
              onClick={onUp}
              aria-label="Up"
            >
              <ArrowUp />
            </Button>
          </SimpleTooltip>
        </div>
      </div>

      {/* Center: Arke-style quiet search box */}
      <div className="flex max-w-[460px] flex-1 items-center" data-tauri-drag-region>
        <div className="relative flex h-8 w-full items-center rounded-[var(--rr-r-8)] border border-[var(--rr-line)] bg-[var(--rr-wash)] transition-colors duration-[120ms] focus-within:border-[var(--rr-signal-line)] focus-within:bg-[var(--rr-surface)]">
          <Search
            className="pointer-events-none absolute left-2.5 size-3.5 shrink-0 text-[var(--rr-text-subtle)]"
            aria-hidden="true"
          />
          <input
            ref={searchInputRef}
            type="text"
            value={searchQuery}
            onChange={(e) => onSearchChange(e.target.value)}
            placeholder="Filter entries"
            aria-label="Filter entries"
            className="h-full w-full rounded-[var(--rr-r-8)] bg-transparent pr-14 pl-8 text-[13px] text-foreground placeholder:text-[var(--rr-text-subtle)]"
          />
          {searchQuery ? (
            <button
              type="button"
              onClick={() => onSearchChange("")}
              aria-label="Clear filter"
              className="absolute right-1.5 inline-flex size-5 cursor-pointer items-center justify-center rounded-[var(--rr-r-4)] text-[var(--rr-text-subtle)] hover:bg-[var(--rr-wash-strong)] hover:text-foreground"
            >
              <X className="size-3.5" />
            </button>
          ) : (
            <Keycap className="pointer-events-none absolute right-2 hidden sm:inline-flex">
              Ctrl+F
            </Keycap>
          )}
        </div>
      </div>

      {/* Right: Theme, Settings, Native-style Window Captions */}
      <div className="flex items-center gap-0.5">
        <SimpleTooltip content={themeLabel}>
          <Button
            variant="ghost"
            size="icon"
            onClick={onCycleTheme}
            aria-label={themeLabel}
          >
            {theme === "light" ? <Sun /> : theme === "dark" ? <Moon /> : <Contrast />}
          </Button>
        </SimpleTooltip>

        {updateAvailableVersion ? (
          <SimpleTooltip content={`Update available: v${updateAvailableVersion}`}>
            <button
              type="button"
              onClick={onOpenSettings}
              className="mr-1 inline-flex h-7 cursor-pointer items-center gap-1 rounded-[var(--rr-r-8)] border border-[var(--rr-signal-line)] bg-[var(--rr-signal-wash)] px-2 text-[11px] font-medium text-[var(--rr-signal)] transition-colors hover:bg-[var(--rr-signal-wash-hover)]"
            >
              Update v{updateAvailableVersion}
            </button>
          </SimpleTooltip>
        ) : null}

        <SimpleTooltip content="Settings">
          <Button
            variant="ghost"
            size="icon"
            onClick={onOpenSettings}
            aria-label="Settings"
          >
            <Settings />
          </Button>
        </SimpleTooltip>

        <div className="ml-1 flex items-center">
          <button
            type="button"
            aria-label="Minimize"
            onClick={() => windowControls.minimize()}
            className="inline-flex h-8 w-10 cursor-pointer items-center justify-center rounded-[var(--rr-r-4)] text-[var(--rr-text-muted)] transition-colors hover:bg-[var(--rr-wash-strong)] hover:text-foreground"
          >
            <Minus className="size-3.5" />
          </button>
          <button
            type="button"
            aria-label="Maximize"
            onClick={() => windowControls.toggleMaximize()}
            className="inline-flex h-8 w-10 cursor-pointer items-center justify-center rounded-[var(--rr-r-4)] text-[var(--rr-text-muted)] transition-colors hover:bg-[var(--rr-wash-strong)] hover:text-foreground"
          >
            <Square className="size-3" />
          </button>
          <button
            type="button"
            aria-label="Close"
            onClick={() => windowControls.close()}
            className="inline-flex h-8 w-10 cursor-pointer items-center justify-center rounded-[var(--rr-r-4)] text-[var(--rr-text-muted)] transition-colors hover:bg-[var(--rr-danger)] hover:text-white"
          >
            <X className="size-3.5" />
          </button>
        </div>
      </div>
    </header>
  );
}

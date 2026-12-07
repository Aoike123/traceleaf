/* Clean inline 12–16px stroke SVGs — zero icon libraries, zero emojis. */

interface IconProps {
  size?: number;
  className?: string;
}

function svgProps(size: number, className?: string) {
  return {
    width: size,
    height: size,
    viewBox: '0 0 16 16',
    fill: 'none',
    stroke: 'currentColor',
    strokeWidth: 1.5,
    'aria-hidden': true as const,
    className,
  };
}

export function ChevronIcon({ size = 12, className = 'chev' }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeWidth={1.5}>
      <path d="M4.5 2.5L8 6l-3.5 3.5" />
    </svg>
  );
}

export function FolderIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)}>
      <path d="M2 4.2A1.2 1.2 0 0 1 3.2 3h3l1.3 1.5h5.3A1.2 1.2 0 0 1 14 5.7v6.1a1.2 1.2 0 0 1-1.2 1.2H3.2A1.2 1.2 0 0 1 2 11.8V4.2z" />
    </svg>
  );
}

export function InboxIcon({ size = 14, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)}>
      <path d="M2.5 9.5h3.2l1 1.6h2.6l1-1.6h3.2M3.2 3.5h9.6l1 6v3.2a.8.8 0 0 1-.8.8H3a.8.8 0 0 1-.8-.8V9.5l1-6z" />
    </svg>
  );
}

export function GlobeIcon({ size = 14, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)}>
      <circle cx="8" cy="8" r="5.8" />
      <path d="M2.5 8h11M8 2.2c1.7 1.6 2.5 3.6 2.5 5.8S9.7 12.2 8 13.8M8 2.2C6.3 3.8 5.5 5.8 5.5 8s.8 4.2 2.5 5.8" />
    </svg>
  );
}

export function MatrixIcon({ size = 14, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)}>
      <rect x="2.5" y="2.5" width="4.5" height="4.5" rx="1" />
      <rect x="9" y="2.5" width="4.5" height="4.5" rx="1" />
      <rect x="2.5" y="9" width="4.5" height="4.5" rx="1" />
      <rect x="9" y="9" width="4.5" height="4.5" rx="1" />
    </svg>
  );
}

export function EngineIcon({ size = 14, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)}>
      <path d="M5.5 2.5v2M10.5 2.5v2M5.5 11.5v2M10.5 11.5v2M2.5 5.5h2M2.5 10.5h2M11.5 5.5h2M11.5 10.5h2" />
      <rect x="4.5" y="4.5" width="7" height="7" rx="1.2" />
    </svg>
  );
}

export function SettingsIcon({ size = 14, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)}>
      <path d="M2 5h3m4 0h5M2 11h6m4 0h2" />
      <circle cx="7" cy="5" r="1.8" />
      <circle cx="10" cy="11" r="1.8" />
    </svg>
  );
}

export function PlayFrameIcon({ size = 14, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)}>
      <rect x="2.2" y="3.2" width="11.6" height="9.6" rx="1.6" />
      <path d="M6.4 5.8l4 2.2-4 2.2V5.8z" />
    </svg>
  );
}

export function ClapperIcon({ size = 14, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)}>
      <rect x="2.2" y="3.2" width="11.6" height="9.6" rx="1.6" />
      <path d="M2.2 6h11.6" />
    </svg>
  );
}

export function TrashIcon({ size = 14, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)}>
      <path d="M3 4.5h10M5.5 4.5V3h5v1.5M4.2 4.5l.6 8.5h6.4l.6-8.5" />
    </svg>
  );
}

export function PlusIcon({ size = 12, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)}>
      <path d="M6 2.5v7M2.5 6h7" />
    </svg>
  );
}

export function PanelRightIcon({ size = 14, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)}>
      <rect x="1.8" y="2.5" width="12.4" height="11" rx="2" />
      <path d="M10.5 2.5v11" />
    </svg>
  );
}

export function PanelLeftIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)}>
      <rect x="1.8" y="2.5" width="12.4" height="11" rx="2" />
      <path d="M5.5 2.5v11" />
    </svg>
  );
}

export function RefreshIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)}>
      <path d="M13.5 8a5.5 5.5 0 1 1-1.4-3.7M13.5 2.5v2.8h-2.8" />
    </svg>
  );
}

export function ShieldIcon({ size = 14, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)}>
      <path d="M8 1.8l5 2v4c0 3.2-2.1 5.6-5 6.4-2.9-.8-5-3.2-5-6.4v-4l5-2z" />
    </svg>
  );
}

export function SendArrowIcon({ size = 14, className }: IconProps) {
  return (
    <svg
      {...svgProps(size, className)}
      strokeWidth={1.65}
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d="M8 12.5V3.5M4 7.5L8 3.5l4 4" />
    </svg>
  );
}

export function CloseIcon({ size = 12, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round">
      <path d="M4 4l8 8M12 4l-8 8" />
    </svg>
  );
}

export function CursorIcon({ size = 16, className }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 18 18" aria-hidden="true" className={className}>
      <path
        d="M3 2l11.2 5.9-4.8 1.4-2.2 4.7L3 2z"
        fill="var(--accent)"
        stroke="var(--fg)"
        strokeWidth="1.35"
        strokeLinejoin="round"
      />
    </svg>
  );
}

export function CopyIcon({ size = 12, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)}>
      <rect x="5.5" y="5.5" width="8" height="8" rx="1.4" />
      <path d="M10.5 5.5V3.9A1.4 1.4 0 0 0 9.1 2.5H3.9A1.4 1.4 0 0 0 2.5 3.9v5.2a1.4 1.4 0 0 0 1.4 1.4h1.6" />
    </svg>
  );
}

export function CheckIcon({ size = 12, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <path d="M3 8.4l3.2 3.1L13 4.8" />
    </svg>
  );
}

export function ExternalIcon({ size = 12, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <path d="M6 3.5H3.5v9h9V10M9 3.5h3.5V7M12.5 3.5L7 9" />
    </svg>
  );
}

export function BackArrowIcon({ size = 12, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <path d="M12.5 8H3.5M7 4.5L3.5 8 7 11.5" />
    </svg>
  );
}

export function TerminalIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <rect x="1.8" y="2.8" width="12.4" height="10.4" rx="2" />
      <path d="M4.5 6.2L6.6 8l-2.1 1.8M8.4 10h3" />
    </svg>
  );
}

export function DrawerIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)}>
      <rect x="1.8" y="2.5" width="12.4" height="11" rx="2" />
      <path d="M6 2.5v11" />
    </svg>
  );
}

export function ZoomIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)}>
      <circle cx="7" cy="7" r="4.3" />
      <path d="M10.3 10.3L13.5 13.5" />
    </svg>
  );
}

export function ZoomInIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round">
      <circle cx="7" cy="7" r="4.3" />
      <path d="M10.3 10.3L13.5 13.5M5 7h4M7 5v4" />
    </svg>
  );
}

export function ZoomOutIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round">
      <circle cx="7" cy="7" r="4.3" />
      <path d="M10.3 10.3L13.5 13.5M5 7h4" />
    </svg>
  );
}

export function ExportIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <path d="M8 10.5V2.5M5 5.5L8 2.5l3 3M3 11v2.5h10V11" />
    </svg>
  );
}

export function LinkIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round">
      <path d="M6.5 9.5l3-3M5.6 7.4L4 9a2.4 2.4 0 0 0 3.4 3.4l1.4-1.4M10.4 8.6L12 7a2.4 2.4 0 0 0-3.4-3.4L7.2 5" />
    </svg>
  );
}

export function NavBackIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <path d="M10 3.5L5.5 8l4.5 4.5" />
    </svg>
  );
}

export function NavForwardIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <path d="M6 3.5L10.5 8 6 12.5" />
    </svg>
  );
}

export function LibraryIcon({ size = 14, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <rect x="2.2" y="2.5" width="4.8" height="4.5" rx="1" />
      <rect x="9" y="2.5" width="4.8" height="4.5" rx="1" />
      <rect x="2.2" y="9" width="4.8" height="4.5" rx="1" />
      <rect x="9" y="9" width="4.8" height="4.5" rx="1" />
    </svg>
  );
}

export function WorkshopIcon({ size = 14, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <path d="M3 3.2h10v9.6H3z" />
      <path d="M5.5 6h5M5.5 8.5h5M5.5 11h3" />
    </svg>
  );
}

export function TelemetryIcon({ size = 14, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <path d="M2 9.5h2.5l1.6-4.5 2.4 6.5 1.8-4H14" />
    </svg>
  );
}

export function PropsIcon({ size = 14, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <path d="M2.5 4.5h11M2.5 8h7M2.5 11.5h9" />
    </svg>
  );
}

export function AssistantIcon({ size = 14, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <path d="M3 3.5h10a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1H6.5L3.5 14v-2.5H3a1 1 0 0 1-1-1v-6a1 1 0 0 1 1-1z" />
    </svg>
  );
}

export function PlayIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinejoin="round">
      <path d="M5 3.5l7.5 4.5L5 12.5V3.5z" fill="currentColor" stroke="none" />
    </svg>
  );
}

export function PauseIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round">
      <path d="M5.5 3.8v8.4M10.5 3.8v8.4" strokeWidth={1.8} />
    </svg>
  );
}

export function SkipStartIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <path d="M4 3.8v8.4M12 4.2L6.2 8 12 11.8V4.2z" />
    </svg>
  );
}

export function StepBackIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <path d="M10.5 3.8L5.5 8l5 4.2" />
    </svg>
  );
}

export function StepForwardIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <path d="M5.5 3.8L10.5 8l-5 4.2" />
    </svg>
  );
}

export function UndoIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <path d="M5.2 4.8L2.8 7.2l2.4 2.4M3.2 7.2h6.3a3.6 3.6 0 1 1 0 7.2H7" />
    </svg>
  );
}

export function RedoIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <path d="M10.8 4.8l2.4 2.4-2.4 2.4M12.8 7.2H6.5a3.6 3.6 0 1 0 0 7.2H9" />
    </svg>
  );
}

export function VolumeIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <path d="M3 6.5h2.6L9 3.8v8.4L5.6 9.5H3V6.5z" />
      <path d="M11.4 5.5a3.5 3.5 0 0 1 0 5M13.2 4a5.6 5.6 0 0 1 0 8" />
    </svg>
  );
}

export function MuteIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <path d="M3 6.5h2.6L9 3.8v8.4L5.6 9.5H3V6.5z" />
      <path d="M11.5 6l3 4M14.5 6l-3 4" />
    </svg>
  );
}

export function BotIcon({ size = 14, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <rect x="3" y="4.5" width="10" height="8" rx="2" />
      <path d="M8 2.2v2.3M6 8.2h.01M10 8.2h.01M5.5 10.5h5" />
    </svg>
  );
}

export function HubIcon({ size = 14, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <circle cx="8" cy="8" r="2.1" />
      <circle cx="3.2" cy="4" r="1.4" />
      <circle cx="12.8" cy="4" r="1.4" />
      <circle cx="3.2" cy="12" r="1.4" />
      <circle cx="12.8" cy="12" r="1.4" />
      <path d="M4.3 5l2.2 1.8M11.7 5L9.5 6.8M4.3 11l2.2-1.8M11.7 11L9.5 9.2" />
    </svg>
  );
}

export function MoreHorizontalIcon({ size = 14, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round">
      <circle cx="3.8" cy="8" r="1" fill="currentColor" stroke="none" />
      <circle cx="8" cy="8" r="1" fill="currentColor" stroke="none" />
      <circle cx="12.2" cy="8" r="1" fill="currentColor" stroke="none" />
    </svg>
  );
}

export function KeyIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <circle cx="5.5" cy="9.5" r="2.7" />
      <path d="M7.6 7.4L13 2M11 4l1.8 1.8" />
    </svg>
  );
}

export function BranchIcon({ size = 13, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <circle cx="4.5" cy="3.5" r="1.5" />
      <circle cx="4.5" cy="12.5" r="1.5" />
      <circle cx="11.5" cy="6" r="1.5" />
      <path d="M4.5 5v6M4.5 10c0-2.5 7-1 7-2.5" />
    </svg>
  );
}

export function ArrowUpIcon({ size = 12, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <path d="M8 12.5V3.5M4.5 7L8 3.5 11.5 7" />
    </svg>
  );
}

export function ArrowDownIcon({ size = 12, className }: IconProps) {
  return (
    <svg {...svgProps(size, className)} strokeLinecap="round" strokeLinejoin="round">
      <path d="M8 3.5v9M4.5 9L8 12.5 11.5 9" />
    </svg>
  );
}

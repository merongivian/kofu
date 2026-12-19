// The music player's icons (drawn, not emoji: they look the same on every
// device and follow the text color).

type IconProps = { size?: number };

const svg = (size: number, children: React.ReactNode) => (
  <svg width={size} height={size} viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
    {children}
  </svg>
);

export function PlayIcon({ size = 24 }: IconProps) {
  return svg(size, <path d="M8 5.14v13.72c0 .78.85 1.26 1.52.86l11.04-6.86a1 1 0 0 0 0-1.72L9.52 4.28A1 1 0 0 0 8 5.14Z" />);
}

export function PauseIcon({ size = 24 }: IconProps) {
  return svg(
    size,
    <>
      <rect x="6" y="4.5" width="4" height="15" rx="1.2" />
      <rect x="14" y="4.5" width="4" height="15" rx="1.2" />
    </>,
  );
}

export function NextIcon({ size = 24 }: IconProps) {
  return svg(
    size,
    <>
      <path d="M5 6.13v11.74c0 .77.84 1.25 1.5.86l9.36-5.87a1 1 0 0 0 0-1.72L6.5 5.27A1 1 0 0 0 5 6.13Z" />
      <rect x="17" y="5" width="2.6" height="14" rx="1.1" />
    </>,
  );
}

export function PreviousIcon({ size = 24 }: IconProps) {
  return svg(
    size,
    <>
      <path d="M19 6.13v11.74c0 .77-.84 1.25-1.5.86l-9.36-5.87a1 1 0 0 1 0-1.72l9.36-5.87A1 1 0 0 1 19 6.13Z" />
      <rect x="4.4" y="5" width="2.6" height="14" rx="1.1" />
    </>,
  );
}

export function ChevronDownIcon({ size = 24 }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="m6 9 6 6 6-6" />
    </svg>
  );
}

/** Settings: a gear. */
export function GearIcon({ size = 24 }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="12" cy="12" r="3" />
      <path d="M19.4 15a1.7 1.7 0 0 0 .34 1.87l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.7 1.7 0 0 0-1.87-.34 1.7 1.7 0 0 0-1 1.55V21a2 2 0 1 1-4 0v-.09a1.7 1.7 0 0 0-1.1-1.55 1.7 1.7 0 0 0-1.87.34l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06A1.7 1.7 0 0 0 4.6 15a1.7 1.7 0 0 0-1.55-1H3a2 2 0 1 1 0-4h.09A1.7 1.7 0 0 0 4.6 8.9a1.7 1.7 0 0 0-.34-1.87l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.7 1.7 0 0 0 1.87.34H9a1.7 1.7 0 0 0 1-1.55V3a2 2 0 1 1 4 0v.09a1.7 1.7 0 0 0 1 1.55 1.7 1.7 0 0 0 1.87-.34l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.7 1.7 0 0 0-.34 1.87V9a1.7 1.7 0 0 0 1.55 1H21a2 2 0 1 1 0 4h-.09a1.7 1.7 0 0 0-1.55 1Z" />
    </svg>
  );
}

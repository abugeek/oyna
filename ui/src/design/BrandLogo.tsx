import React from "react";

export interface BrandProps extends React.SVGProps<SVGSVGElement> {
  size?: number | string;
  glow?: boolean;
}

export function OynaMark({ size = 28, glow = true, className = "", ...props }: BrandProps) {
  const filterId = React.useId();

  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 512 512"
      fill="none"
      className={className}
      style={{ display: "inline-block", verticalAlign: "middle", flexShrink: 0 }}
      {...props}
    >
      <defs>
        <linearGradient id={`stream-${filterId}`} x1="15%" y1="85%" x2="85%" y2="15%">
          <stop offset="0%" stopColor="#06b6d4" />
          <stop offset="45%" stopColor="#10b981" />
          <stop offset="85%" stopColor="#34d399" />
          <stop offset="100%" stopColor="#a7f3d0" />
        </linearGradient>

        <linearGradient id={`rim-${filterId}`} x1="0%" y1="0%" x2="100%" y2="100%">
          <stop offset="0%" stopColor="#ffffff" stopOpacity={0.6} />
          <stop offset="40%" stopColor="#38bdf8" stopOpacity={0.3} />
          <stop offset="100%" stopColor="#10b981" stopOpacity={0.15} />
        </linearGradient>

        {glow && (
          <filter id={`bloom-${filterId}`} x="-20%" y="-20%" width="140%" height="140%">
            <feGaussianBlur stdDeviation="14" result="blur" />
            <feComposite in="SourceGraphic" in2="blur" operator="over" />
          </filter>
        )}
      </defs>

      <g filter={glow ? `url(#bloom-${filterId})` : undefined}>
        {/* Back Translucent Host Display Pane */}
        <rect
          x="186"
          y="86"
          width="220"
          height="220"
          rx="42"
          transform="rotate(45 296 196)"
          fill="#0f172a"
          fillOpacity={0.45}
          stroke="rgba(255, 255, 255, 0.22)"
          strokeWidth="3.5"
        />

        {/* Front Translucent Client Viewport Pane */}
        <rect
          x="106"
          y="166"
          width="220"
          height="220"
          rx="42"
          transform="rotate(45 216 276)"
          fill="#111827"
          fillOpacity={0.82}
          stroke={`url(#rim-${filterId})`}
          strokeWidth="4.5"
        />

        {/* Ambient Glow behind Leaf */}
        <path
          d="M 120 380 C 130 260, 240 130, 390 120 C 380 240, 270 370, 120 380 Z"
          fill={`url(#stream-${filterId})`}
          opacity={0.32}
        />

        {/* The Orchard Leaf Core Outline */}
        <path
          d="M 124 388 C 134 264, 248 132, 388 124 C 378 248, 264 380, 124 388 Z"
          fill="none"
          stroke={`url(#stream-${filterId})`}
          strokeWidth="13"
          strokeLinejoin="round"
        />

        {/* Central Spine Beam */}
        <line
          x1="124"
          y1="388"
          x2="388"
          y2="124"
          stroke="#ffffff"
          strokeWidth="8"
          strokeLinecap="round"
        />

        {/* Dynamic Branch Veins */}
        <path
          d="M 212 300 Q 230 240 270 216"
          stroke={`url(#stream-${filterId})`}
          strokeWidth="6.5"
          strokeLinecap="round"
          fill="none"
        />
        <path
          d="M 212 300 Q 180 340 168 360"
          stroke={`url(#stream-${filterId})`}
          strokeWidth="5.5"
          strokeLinecap="round"
          fill="none"
        />
        <path
          d="M 276 236 Q 310 200 350 190"
          stroke={`url(#stream-${filterId})`}
          strokeWidth="6.5"
          strokeLinecap="round"
          fill="none"
        />
        <path
          d="M 276 236 Q 240 290 220 320"
          stroke={`url(#stream-${filterId})`}
          strokeWidth="5.5"
          strokeLinecap="round"
          fill="none"
        />
        <path
          d="M 336 176 Q 360 156 376 150"
          stroke={`url(#stream-${filterId})`}
          strokeWidth="5.5"
          strokeLinecap="round"
          fill="none"
        />

        {/* High-speed Stream Flares */}
        <circle cx="124" cy="388" r="10" fill="#06b6d4" />
        <circle cx="124" cy="388" r="5" fill="#ffffff" />
        <circle cx="388" cy="124" r="15" fill="#34d399" opacity={0.7} />
        <circle cx="388" cy="124" r="8" fill="#ffffff" />
      </g>
    </svg>
  );
}

export interface OynaLogoProps {
  size?: number;
  showSubtitle?: boolean;
  className?: string;
  badge?: string;
}

export function OynaLogo({
  size = 28,
  showSubtitle = false,
  className = "",
  badge,
}: OynaLogoProps) {
  return (
    <div
      className={className}
      style={{
        display: "inline-flex",
        alignItems: "center",
        gap: Math.max(8, Math.round(size * 0.35)),
        userSelect: "none",
      }}
    >
      <OynaMark size={size} glow={true} />
      <div style={{ display: "flex", flexDirection: "column", lineHeight: 1.1 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
          <span
            style={{
              fontSize: Math.round(size * 0.68),
              fontWeight: 700,
              letterSpacing: "-0.025em",
              color: "#f8fafc",
            }}
          >
            Orchard<span style={{ color: "#10b981", fontWeight: 600 }}>Pane</span>
          </span>
          {badge && (
            <span
              style={{
                fontSize: Math.max(9, Math.round(size * 0.35)),
                fontWeight: 600,
                letterSpacing: "0.04em",
                padding: "1px 5px",
                borderRadius: 4,
                background: "rgba(16, 185, 129, 0.15)",
                color: "#34d399",
                border: "1px solid rgba(16, 185, 129, 0.3)",
                textTransform: "uppercase",
              }}
            >
              {badge}
            </span>
          )}
        </div>
        {showSubtitle && (
          <span
            style={{
              fontSize: Math.max(8, Math.round(size * 0.3)),
              fontWeight: 600,
              letterSpacing: "0.12em",
              color: "#64748b",
              marginTop: 2,
              textTransform: "uppercase",
            }}
          >
            Ultra-Stream Engine
          </span>
        )}
      </div>
    </div>
  );
}

export const OrchardLogo = OynaLogo;
export const OrchardMark = OynaMark;

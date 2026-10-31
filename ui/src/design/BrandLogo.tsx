import type { SVGProps } from "react";
export interface BrandProps extends SVGProps<SVGSVGElement> {
  size?: number | string;
  glow?: boolean;
}
export function OrchardMark({ size = 28, glow: _glow, ...props }: BrandProps) {
  // Oyna "Twin Shutters" mark, small-size cut (assets/brand/oyna/oyna-symbol-small.svg).
  return (
    <svg
      width={size}
      height={size}
      viewBox="-16 -16 288 288"
      fill="currentColor"
      aria-hidden="true"
      {...props}
    >
      <path d="M0,0 H112 V48 H48 V208 H112 V256 H0 Z M256,0 V256 H144 V208 H208 V48 H144 V0 Z M112,82.75 V173.25 A48,48 0 1 1 112,82.75 Z M144,82.75 A48,48 0 1 1 144,173.25 Z" />
    </svg>
  );
}
export function OrchardLogo({
  size = 28,
}: {
  size?: number;
  badge?: string;
  showSubtitle?: boolean;
}) {
  return (
    <div className="brand">
      <OrchardMark size={size} />
      <span>OrchardPane</span>
    </div>
  );
}

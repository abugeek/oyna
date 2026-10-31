import type { SVGProps } from 'react';
export interface BrandProps extends SVGProps<SVGSVGElement> { size?: number | string; glow?: boolean }
export function OrchardMark({ size = 28, glow: _glow, ...props }: BrandProps) {
 return <svg width={size} height={size} viewBox="0 0 32 32" fill="currentColor" aria-hidden="true" {...props}><path d="M3 9 14 4v24H5a2 2 0 0 1-2-2V9Zm15 0 11-5v22a2 2 0 0 1-2 2h-9V9Z" /></svg>;
}
export function OrchardLogo({ size = 28 }: { size?: number; badge?: string; showSubtitle?: boolean }) {
 return <div className="brand"><OrchardMark size={size} /><span>OrchardPane</span></div>;
}

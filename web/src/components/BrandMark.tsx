import type { ReactNode } from "react";

/** DriveHub logo tile, 1:1 with the approved icon.svg. Colors and corners never follow the theme or skin. */
export function BrandMark({ children }: { children?: ReactNode }) {
  return (
    <span data-brand-mark className="relative flex size-9 shrink-0 rounded-[calc(100%*114/512)] shadow-card">
      <svg viewBox="0 0 512 512" className="size-full" aria-hidden>
        <rect width="512" height="512" rx="114" fill="#171513" />
        <rect x="2" y="2" width="508" height="508" rx="112" fill="none" stroke="#38332E" strokeWidth="4" />
        <path d="M172,138H340L396,226H116Z" fill="#A29B91" stroke="#A29B91" strokeWidth="28" strokeLinejoin="round" />
        <rect x="88" y="258" width="336" height="132" rx="28" fill="#FAF9F7" />
        <rect x="132" y="312" width="132" height="24" rx="12" fill="#171513" />
        <circle cx="364" cy="324" r="26" fill="#F0522B" />
      </svg>
      {children}
    </span>
  );
}

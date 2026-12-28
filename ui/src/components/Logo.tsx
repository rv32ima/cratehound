export function Logo({ size = 34 }: { size?: number }) {
  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      viewBox="0 0 128 128"
      width={size}
      height={size}
      role="img"
      aria-label="cratehound logo"
      style={{ flexShrink: 0 }}
    >
      <circle cx="82" cy="48" r="35" fill="#e6e8f0" />
      <circle cx="82" cy="48" r="28" fill="none" stroke="#0f1014" strokeWidth="2.5" strokeDasharray="26 8 14 6" />
      <circle cx="82" cy="48" r="21" fill="none" stroke="#0f1014" strokeWidth="2" strokeDasharray="16 10 30 6" />
      <circle cx="82" cy="48" r="12" fill="#f28fad" />
      <circle cx="82" cy="48" r="4" fill="#0f1014" />
      <path
        d="M 15 88 L 21 52 L 17 24 L 35 37 L 46 35 L 55 21 L 59 42 L 73 50 L 77 56 L 71 64 L 56 66 L 51 74 L 54 88 Z"
        fill="#0f1014"
        stroke="#e6e8f0"
        strokeWidth="3.5"
        strokeLinejoin="bevel"
      />
      <polygon points="41,48 50,46 47,53" fill="#f28fad" />
      <polygon points="71,52 76,56 71,59" fill="#f28fad" />
      <path d="M 19 77 L 52 73" stroke="#f28fad" strokeWidth="4" strokeLinecap="butt" />
      <rect x="11" y="88" width="106" height="28" fill="#0f1014" stroke="#e6e8f0" strokeWidth="3.5" />
      <line x1="11" y1="99" x2="117" y2="99" stroke="#e6e8f0" strokeWidth="2.5" />
      <line x1="35" y1="88" x2="35" y2="116" stroke="#e6e8f0" strokeWidth="2.5" />
      <line x1="93" y1="88" x2="93" y2="116" stroke="#e6e8f0" strokeWidth="2.5" />
      <rect x="52" y="92" width="24" height="4" fill="#f28fad" />
    </svg>
  );
}

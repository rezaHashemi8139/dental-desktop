import type { SVGProps } from "react";

const CANDLES = [
  { x: 7, color: "#38bdf8" },
  { x: 12, color: "#a855f7" },
  { x: 17, color: "#34d399" },
];

/**
 * A birthday cake with lit candles in bright colours, beside "Happy birthday" in the header
 * on the user's own birthday.
 */
export function ColorfulCake(props: SVGProps<SVGSVGElement>) {
  return (
    <svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" aria-hidden="true" {...props}>
      {CANDLES.map(({ x, color }) => (
        <g key={x}>
          <rect x={x - 0.8} y="7" width="1.6" height="5.5" rx="0.5" fill={color} />
          <path d={`M${x} 2.2c1 1.3 1.4 2.2 1.4 2.9a1.4 1.4 0 0 1-2.8 0c0-.7.4-1.6 1.4-2.9Z`} fill="#f97316" />
        </g>
      ))}
      <rect x="3" y="12" width="18" height="9" rx="2" fill="#ec4899" />
      <rect x="3" y="17.6" width="18" height="1.4" fill="#facc15" />
      <path
        d="M3 14a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2v1.5q-1.5 2-3 0q-1.5-2-3 0q-1.5 2-3 0q-1.5-2-3 0q-1.5 2-3 0q-1.5-2-3 0Z"
        fill="#fdf2f8"
      />
      <rect x="1.5" y="20.6" width="21" height="1.6" rx="0.8" fill="#9d174d" />
    </svg>
  );
}

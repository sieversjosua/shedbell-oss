import type React from "react";
import { Interactive } from "remotion";

type CursorProps = {
  readonly style?: React.CSSProperties;
};

/** The macOS arrow pointer. The hot spot is the top-left corner of the box. */
const CursorInner: React.FC<CursorProps> = ({ style }) => (
  <svg viewBox="0 0 16 22" style={{ display: "block", overflow: "visible", ...style }}>
    <path
      d="M1.5 1.5 L1.5 17.2 L5.3 13.6 L8.1 19.9 L11.1 18.6 L8.3 12.4 L13.7 12.4 Z"
      fill="#000"
      stroke="#fff"
      strokeWidth="1.4"
      strokeLinejoin="round"
    />
  </svg>
);

export const Cursor = Interactive.create({
  Component: CursorInner,
  layout: "none",
});

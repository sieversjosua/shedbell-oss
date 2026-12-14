/**
 * Where the devices sit on the stage for each format, and the three camera framings. Stage
 * coordinates equal composition pixels when the camera is at the wide framing (scale 1).
 */

export type Framing = {
  /** Stage point that sits at the centre of the frame. */
  readonly x: number;
  readonly y: number;
  readonly scale: number;
};

export type Layout = {
  readonly width: number;
  readonly height: number;
  /** The captured Chrome window is 1120 × 700 points; `scale` is stage pixels per point. */
  readonly mac: { readonly x: number; readonly y: number; readonly scale: number };
  readonly terminal: {
    readonly x: number;
    readonly y: number;
    readonly width: number;
    readonly height: number;
    readonly fontSize: number;
  };
  /** Outer phone body. Width follows from the screen's 906 × 1970 aspect and the bezel. */
  readonly phone: { readonly x: number; readonly y: number; readonly height: number };
  readonly camera: {
    readonly wide: Framing;
    readonly phone: Framing;
    readonly both: Framing;
  };
};

export const DESKTOP: Layout = {
  width: 2400,
  height: 1000,
  mac: { x: 270, y: 110, scale: 1 },
  terminal: { x: 230, y: 664, width: 500, height: 220, fontSize: 19 },
  phone: { x: 1850, y: 62, height: 860 },
  camera: {
    wide: { x: 1200, y: 500, scale: 1 },
    phone: { x: 1900, y: 310, scale: 1.75 },
    both: { x: 1290, y: 490, scale: 1.1 },
  },
};

/**
 * Portrait: the Mac window runs off the left edge (its empty left third is cropped by the frame,
 * the sign-in column stays whole), the phone stands in front on the right, the terminal below.
 */
export const MOBILE: Layout = {
  width: 1080,
  height: 1350,
  mac: { x: -200, y: 44, scale: 1 },
  terminal: { x: 36, y: 820, width: 400, height: 190, fontSize: 15 },
  phone: { x: 640, y: 400, height: 910 },
  camera: {
    wide: { x: 540, y: 675, scale: 1 },
    phone: { x: 850, y: 640, scale: 1.5 },
    both: { x: 548, y: 670, scale: 1.03 },
  },
};

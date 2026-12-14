import { Easing, interpolate } from "remotion";
import type { Framing } from "./layouts";

export type CameraKeyframe = {
  readonly t: number;
  readonly framing: Framing;
};

const ease = Easing.bezier(0.6, 0, 0.25, 1);

/** The framing at second `t`: holds on a keyframe until the next one, eases between them. */
export const framingAt = (keyframes: readonly CameraKeyframe[], t: number): Framing => {
  const times = keyframes.map((k) => k.t);
  const pick = (key: keyof Framing) =>
    interpolate(
      t,
      times,
      keyframes.map((k) => k.framing[key]),
      { easing: ease, extrapolateLeft: "clamp", extrapolateRight: "clamp" },
    );
  return { x: pick("x"), y: pick("y"), scale: pick("scale") };
};

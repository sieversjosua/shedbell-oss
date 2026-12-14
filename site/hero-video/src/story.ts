/**
 * A story is one phone recording, the Chrome window it drives on the Mac and the agent's terminal,
 * all on the recording's clock. All times are seconds. "src" is time in the recording, "comp" is
 * time in the composition. The recording's dead stretches (a static page while nothing moves) are
 * cut, so one comp second is one recording second inside each clip, and the Mac cursor, the pressed
 * button and the page changes derive from the recording's own clock.
 */

export const FPS = 30;

export type Clip = {
  readonly name: string;
  /** Composition second at which the clip starts. */
  readonly from: number;
  /** Recording second shown at `from`. */
  readonly src: number;
  /** Seconds of recording played. */
  readonly duration: number;
};

/** A point in the captured 1120 × 700 Chrome window, in points. */
export type WindowPoint = { readonly x: number; readonly y: number };

/** The Mac pointer travels from `from` to `to` while the phone's pointer does. */
export type CursorMove = {
  readonly start: number;
  readonly end: number;
  readonly from: WindowPoint;
  readonly to: WindowPoint;
};

export type TerminalPart = {
  readonly text: string;
  /** muted: the prompt; code: what came back from the phone; ok: a success mark. */
  readonly tone?: "muted" | "code" | "ok";
};

export type TerminalLine = {
  /** Composition second at which the line is printed. */
  readonly at: number;
  readonly parts: readonly TerminalPart[];
};

/** Composition moments the camera and the Mac window need from every story. */
export type StoryCues = {
  readonly bannerTap: number;
  readonly sessionOpen: number;
  readonly pinchStart: number;
  readonly tapDone: number;
  /** The three screens dissolve back to their opening state so the last frame equals the first. */
  readonly resetStart: number;
};

export type Story = {
  readonly durationSeconds: number;
  /** Folder under public/ with recording.mp4, first-frame.png and mac-<state>.png. */
  readonly folder: string;
  /** The phone video before the recording starts: the recording's first frame, held. */
  readonly stillUntil: number;
  readonly clips: readonly Clip[];
  readonly cues: StoryCues;
  readonly mac: {
    /** Every captured state; the first is the opening one the loop returns to. */
    readonly states: readonly string[];
    readonly stateAt: (t: number) => string;
    readonly moves: readonly CursorMove[];
  };
  readonly terminal: { readonly lines: readonly TerminalLine[] };
};

/** Maps recording moments to the composition clock; throws for a moment that falls into a cut. */
export const clockFor = (clips: readonly Clip[]) => {
  return (src: number): number => {
    for (const clip of clips) {
      if (src >= clip.src && src < clip.src + clip.duration) {
        return clip.from + (src - clip.src);
      }
    }
    throw new Error(`Recording moment ${src}s falls into a cut`);
  };
};

/** The state whose cue was passed last; `steps` are in time order after the opening state. */
export const stateAt = (opening: string, steps: readonly (readonly [number, string])[]) => {
  return (t: number): string => {
    let state = opening;
    for (const [at, next] of steps) {
      if (t >= at) state = next;
    }
    return state;
  };
};

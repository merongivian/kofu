import type { CapturedFile } from "./types";

/** A screenshot, or why there isn't one. */
export type Shot = { file: CapturedFile } | { file: null; reason: string };

/** Copy the video's current frame (at most 1280 px wide) onto a canvas. */
export function grabFrame(video: HTMLVideoElement): HTMLCanvasElement | string {
  if (!video.videoWidth || !video.videoHeight) return "video not ready";
  const width = Math.min(1280, video.videoWidth);
  const height = Math.round((video.videoHeight / video.videoWidth) * width);
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  const context = canvas.getContext("2d");
  if (!context) return "no canvas";
  try {
    context.drawImage(video, 0, 0, width, height);
    return canvas;
  } catch {
    return "the page may not copy this video";
  }
}

/** A grabbed frame as a JPEG, unless it came out black (copy blocked, or
 * a protected video that's paused). */
export function encode(canvas: HTMLCanvasElement): Shot {
  try {
    const context = canvas.getContext("2d");
    if (!context) return { file: null, reason: "no canvas" };
    if (isBlack(context, canvas.width, canvas.height)) return { file: null, reason: "black frame" };
    const url = canvas.toDataURL("image/jpeg", 0.85);
    return { file: { base64: url.slice(url.indexOf(",") + 1), extension: "jpg" } };
  } catch {
    return { file: null, reason: "the page may not read this video" };
  }
}

/** The video's current frame as a JPEG, or why not. */
export function screenshot(video: HTMLVideoElement): Shot {
  const frame = grabFrame(video);
  return typeof frame === "string" ? { file: null, reason: frame } : encode(frame);
}

/** A fully black frame: what blocked capture looks like. */
function isBlack(context: CanvasRenderingContext2D, width: number, height: number): boolean {
  const { data } = context.getImageData(0, 0, width, height);
  // Every 97th pixel is plenty to tell.
  for (let i = 0; i < data.length; i += 4 * 97) {
    if (data[i] > 8 || data[i + 1] > 8 || data[i + 2] > 8) return false;
  }
  return true;
}

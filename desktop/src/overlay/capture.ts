import type { CapturedFile } from "./types";

/** The video's current frame as a JPEG (at most 1280 px wide), or null when
 * the page can't read it (some copy-protected players give black frames). */
export function screenshot(video: HTMLVideoElement): CapturedFile | null {
  if (!video.videoWidth || !video.videoHeight) return null;
  const width = Math.min(1280, video.videoWidth);
  const height = Math.round((video.videoHeight / video.videoWidth) * width);
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  const context = canvas.getContext("2d");
  if (!context) return null;
  try {
    context.drawImage(video, 0, 0, width, height);
    if (isBlack(context, width, height)) return null;
    const url = canvas.toDataURL("image/jpeg", 0.85);
    return { base64: url.slice(url.indexOf(",") + 1), extension: "jpg" };
  } catch {
    return null; // the page isn't allowed to read this video
  }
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

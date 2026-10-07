/** `features/projects` domain contract. Backend branch: `desktop/04-projects`. */

export type OutputStatus = "ready" | "exporting" | "failed";
export type OutputContainer = "mp4" | "mov" | "mkv";

export interface ProjectOutput {
  id: string;
  title: string;
  episode: string | null;
  filmId: string | null;
  posterUrl: string | null;
  durationSec: number;
  width: number;
  height: number;
  fps: number;
  renderedAt: number;
  version: number;
  sizeBytes: number | null;
  container: OutputContainer;
  status: OutputStatus;
}

export interface ProjectOutputDetail extends ProjectOutput {
  videoUrl: string | null;
  filmSourceTitle: string | null;
  outputLocation: string;
  createdAt: number;
  metadata: Record<string, string>;
}

export interface ExportRequest {
  outputId: string;
  target: "copy" | "reveal" | "transcode";
}

export interface ExportJob {
  jobId: string;
}

export interface OutputByIdQuery {
  outputId: string;
}

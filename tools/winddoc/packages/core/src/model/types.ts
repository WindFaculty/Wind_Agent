/**
 * Mô hình kiến trúc (architecture model) — phần trực quan hóa không suy ra được từ tài liệu:
 * bối cảnh C4, container, luồng tuần tự, máy trạng thái và dòng thời gian.
 * Sơ đồ module, sự kiện và truy vết không nằm ở đây: chúng suy ra từ đồ thị ID của tài liệu.
 */

export type ElementKind = 'person' | 'system' | 'container' | 'component' | 'store' | 'external';
export type RelationKind = 'call' | 'event' | 'data';
export type ZoneTone = 'untrusted' | 'gate' | 'trusted' | 'external' | 'neutral';
export type Tone = 'neutral' | 'ok' | 'warn' | 'err' | 'info';

export interface ModelElement {
  key: string;
  kind: ElementKind;
  title: string;
  summary?: string;
  tech?: string;
  /** ID entity hoặc Document ID mà phần tử này dẫn tới. */
  ref?: string;
}

export interface ModelRelation {
  from: string;
  to: string;
  label: string;
  kind?: RelationKind;
  ref?: string;
}

interface ViewBase {
  key: string;
  title: string;
  caption?: string;
}

export interface LayeredView extends ViewBase {
  type: 'layered';
  rows: string[][];
  zones?: { title: string; tone: ZoneTone; from: number; to: number }[];
}

export interface DerivedView extends ViewBase {
  type: 'modules' | 'events' | 'trace';
}

export type SequenceStep =
  | { from: string; to: string; label: string; kind?: 'call' | 'event' | 'return'; ref?: string }
  | { note: string; over: string[] }
  | { section: string };

export interface SequenceView extends ViewBase {
  type: 'sequence';
  ref?: string;
  participants: string[];
  steps: SequenceStep[];
}

export interface StateView extends ViewBase {
  type: 'state';
  ref?: string;
  source?: string;
  states: { key: string; title: string; col: number; row: number; tone?: Tone; initial?: boolean; final?: boolean }[];
  groups?: { key: string; title: string; states: string[] }[];
  transitions: { from: string; to: string; label?: string; bend?: number }[];
}

export interface TimelineItem {
  title: string;
  when?: string;
  date?: string;
  summary?: string;
  ref?: string;
  /** Ép trạng thái khi không có tài liệu nguồn; mặc định suy từ trạng thái tài liệu `ref`. */
  state?: 'done' | 'active' | 'planned';
}

export interface TimelineView extends ViewBase {
  type: 'timeline';
  tracks: { title: string; items: TimelineItem[] }[];
}

export type ModelView = LayeredView | DerivedView | SequenceView | StateView | TimelineView;

export interface ArchitectureModel {
  schemaVersion: string;
  title?: string;
  elements: ModelElement[];
  relations: ModelRelation[];
  views: ModelView[];
}

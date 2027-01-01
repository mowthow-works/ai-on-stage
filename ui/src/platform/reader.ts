import type { Participant, ThreadDetail, ThreadSummary } from "../types/stage";

export interface StageView {
  participants: Participant[];
  threads: ThreadSummary[];
  detail: ThreadDetail | null;
}

export interface StageReader {
  start(render: (view: StageView, sidebarOnly?: boolean) => void): Promise<void>;
  select(id: string): void;
}

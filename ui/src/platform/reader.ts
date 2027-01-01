import type { Participant, ThreadDetail, ThreadSummary } from "../types/stage";

export interface StageView {
  participants: Participant[];
  threads: ThreadSummary[];
  detail: ThreadDetail | null;
}

export interface StageReader {
  start(render: (view: StageView, sidebarOnly?: boolean) => void,
    speech: (post: { post_id: string; participant_id: string; display_name: string; body: string } | null,
      speaking: boolean) => void): Promise<void>;
  select(id: string): void;
}

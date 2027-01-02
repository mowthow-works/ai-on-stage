import type {
  BackgroundItem,
  Participant,
  SceneState,
  SpeechDisplayMode,
  ThreadDetail,
  ThreadSummary,
} from "../types/stage";
import type { StageRecordingSnapshot } from "../stage/stageRecorder";

export interface StageView {
  participants: Participant[];
  threads: ThreadSummary[];
  detail: ThreadDetail | null;
}

export interface StageReaderControls {
  applyScene(scene: SceneState): void;
  setSpeechMode(mode: SpeechDisplayMode): void;
  getSpeechMode(): SpeechDisplayMode;
  getLogOpen(): boolean;
  getRecordingSnapshot(): StageRecordingSnapshot;
  setEditMode(open: boolean): void;
  setBackgrounds(items: BackgroundItem[]): void;
}

export interface ReaderSceneAdapter {
  resolveInitialScene(threadId: string | null): SceneState;
  saveScene(threadId: string | null, scene: SceneState, patch: Partial<SceneState>): void;
  resetScene(threadId: string | null): Promise<SceneState>;
  listBackgrounds(): Promise<BackgroundItem[]>;
  uploadImage(file: File): Promise<BackgroundItem>;
  uploadVideo(
    file: File,
    meta: { width?: number; height?: number; duration_ms?: number },
  ): Promise<BackgroundItem>;
  deleteBackground(backgroundId: string): Promise<void>;
  resolveMediaUrl(backgroundId: string, kind: "user" | "user_video"): Promise<string | null>;
  hasAvatarSprites?(participantId: string): boolean;
  onSceneApplied?(scene: SceneState): void;
}

export interface StageReader {
  start(
    render: (view: StageView, sidebarOnly?: boolean) => void,
    speech: (
      post: { post_id: string; participant_id: string; display_name: string; body: string } | null,
      speaking: boolean,
    ) => void,
    controls?: StageReaderControls,
  ): Promise<void>;
  select(id: string): void;
  scene?: ReaderSceneAdapter;
}

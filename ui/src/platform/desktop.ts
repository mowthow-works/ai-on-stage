// Desktop only. Preserve Tauri's generic signatures, errors and unlisten handles.
// get_ui_bridge_info supplies local credentials to StageClient. Neither this
// module nor that client belongs in the cookie-authenticated Web entry point.
export { invoke } from "@tauri-apps/api/core";
export { listen } from "@tauri-apps/api/event";
export const reader: import("./reader").StageReader | undefined = undefined;

import type { EditCommand } from "./editor.ts";

const LOCAL_VIEW_ONLY_TYPES = new Set<EditCommand["type"]>([
  "set_crosshair",
  "set_window_level",
  "set_camera_3d",
  "set_display_flags",
  "set_sdf_debug",
  "set_oblique_plane",
]);

export function compactPendingReplayCommands(commands: readonly EditCommand[]): EditCommand[] {
  if (commands.length === 0) return [];
  let lastResetIdx = -1;
  for (let i = commands.length - 1; i >= 0; i -= 1) {
    if (commands[i].type === "load_phantom") {
      lastResetIdx = i;
      break;
    }
  }
  const relevant = lastResetIdx >= 0 ? commands.slice(lastResetIdx) : commands;
  return relevant.filter((cmd) => !LOCAL_VIEW_ONLY_TYPES.has(cmd.type));
}

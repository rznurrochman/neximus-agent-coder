// "Git" on an agent (its card, its right-click menu, the file manager): opens the agent's window on its Git tab,
// the Git menu's view of the agent's folder (gitk/view.js). app.js says how, so the modules that offer it
// (agent-files.js) don't need to import app.js.
let handler = null;

export function onOpenGit(fn) {
  handler = fn;
}

export function openGit(agent) {
  if (agent) handler?.(agent);
}

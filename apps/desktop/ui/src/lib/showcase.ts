// Showcase mode for screenshots of every screen: `?shot` in the address, on mock data.
// It draws what the desktop app draws (its own window buttons) and, with `?tray`, a
// mockup of the tray menu, since the system tray itself cannot be captured.
const params = new URLSearchParams(globalThis.location?.search ?? '');

export const showcase = params.has('shot');
export const showcaseTray = showcase && params.has('tray');

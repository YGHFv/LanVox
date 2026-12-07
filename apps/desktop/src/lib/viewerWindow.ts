import { WebviewWindow } from "@tauri-apps/api/webviewWindow";

export async function openViewerWindow(source: string, title: string) {
  const existing = await WebviewWindow.getByLabel("screen-viewer");
  if (existing) {
    await existing.emit("lanvox://viewer-source", { source, title });
    await existing.setFocus();
    return;
  }
  await new Promise<void>((resolve, reject) => {
    const viewer = new WebviewWindow("screen-viewer", {
      url: `/?viewer=${encodeURIComponent(source)}&title=${encodeURIComponent(title)}`,
      title: `LanVox · ${title}`,
      width: 640, height: 400, minWidth: 320, minHeight: 220,
      alwaysOnTop: true, resizable: true, center: true,
    });
    void viewer.once("tauri://created", () => resolve());
    void viewer.once("tauri://error", (event) => reject(new Error(String(event.payload))));
  });
}

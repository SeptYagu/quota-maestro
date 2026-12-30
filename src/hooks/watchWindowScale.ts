import { getCurrentWindow } from '@tauri-apps/api/window';

// WebView2 includes text scaling in devicePixelRatio. Tauri's logical pixels
// use the monitor scale alone, and can change before WebView2 catches up.
export function watchWindowScale(apply: (compensation: number) => void) {
  const current = getCurrentWindow();
  let active = true;
  let revision = 0;
  let resolution: MediaQueryList | undefined;
  let unlisten: (() => void) | undefined;
  const update = async () => {
    const request = ++revision;
    const scale = await current.scaleFactor().catch(() => 0);
    if (active && request === revision) {
      const ratio = window.devicePixelRatio;
      apply(scale > 0 && ratio > 0 ? ratio / scale : 1);
    }
  };
  const watch = () => {
    resolution?.removeEventListener('change', watch);
    resolution = window.matchMedia?.(`(resolution: ${window.devicePixelRatio}dppx)`);
    resolution?.addEventListener('change', watch);
    void update();
  };
  watch();
  current.onScaleChanged(update)
    .then(stop => { if (active) unlisten = stop; else stop(); })
    .catch(() => { /* The resolution listener can still detect DPI changes. */ });
  return () => {
    active = false;
    resolution?.removeEventListener('change', watch);
    unlisten?.();
  };
}
